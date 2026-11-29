//! Repository reads go through git, signing through jj.
//!
//! jj renders every read through templates and revsets, and a repository's
//! own config can redefine both: a `template-aliases` entry shadows a
//! keyword such as `description`, a `revset-aliases` entry shadows a builtin
//! such as `bookmarks()`. The owner runs the queue against a repository a
//! session controls, so nothing jj renders is trusted. Bookmarks reach git
//! refs through `jj git export`, and the commit objects, the ancestry, and
//! the signatures are read with git plumbing, which has no such layer. jj
//! runs `jj sign` with every signing setting pinned to the owner's
//! user-scope value, and every jj call pins the git it runs. A release tag
//! is a git object jj does not write, so git signs it, with the gpg
//! program and the key pinned the same way.
//!
//! The repository's own git config is the session's too. A tag write runs
//! with the gpg program and the hooks directory pinned on the command
//! line. A listing, a fetch, or a push runs through `Transport`, a git
//! that reads no config of the repository at all, so no hook, ssh wrapper,
//! askpass, credential helper, transport program, or URL rewrite from the
//! candidate repository acts for the owner.

use super::short;
use super::store::Identity;
use crate::cli::sign::pin_object_reads;
use rune::error::{Error, ErrorKind};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Bookmarks that are never a session's own branch, in the order the
/// protected ref is looked for on the remote.
pub(crate) const PROTECTED: [&str; 3] = ["main", "master", "trunk"];

pub(crate) struct Repo {
    /// The workspace root: where `KEYS` lives and where jj runs.
    pub workspace: PathBuf,
    /// The git directory every workspace of the repository shares.
    pub git_dir: PathBuf,
    /// Whether jj manages the workspace. `open` always finds one. The
    /// unit tests read a plain git store, which exports and imports
    /// nothing and never signs a commit.
    pub jj: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Head {
    pub identity: Identity,
    /// Whether the commit object carries a signature header at all.
    pub signed: bool,
}

/// What the owner's gpg says about a signature.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
    /// The fingerprints of a signature gpg accepts, subkey then primary.
    Good(Vec<String>),
    Rejected(String),
}

/// What `jj sign` reported, classified for the retry rule.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum SignOutcome {
    Signed,
    /// The pinentry or the card timed out; another attempt is reasonable.
    Timeout(String),
    /// The owner cancelled; never retried.
    Cancelled(String),
    /// jj refused to rewrite the commit: it is in `immutable_heads()`,
    /// which for a pushed bookmark means the head is published.
    Immutable(String),
    /// The run asked the key for a commit outside the named set, and the
    /// gpg shim refused it before the key: nothing outside the set is
    /// signed, and the request fails because something redirected the
    /// run. The text names the refused commit.
    Refused(String),
    Failed(String),
}

/// The owner's signing settings, pinned on every `jj sign`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Signing {
    pub program: String,
    pub key: Option<String>,
}

impl Repo {
    /// The repository a path belongs to, located by jj itself.
    pub(crate) fn open(path: &Path) -> Result<Self, Error> {
        let workspace = jj_path(path, &["workspace", "root"]).map_err(|error| {
            Error::new(
                ErrorKind::Config,
                format!("{} is not inside a jj workspace: {error}", path.display()),
            )
        })?;
        let git_dir = jj_path(&workspace, &["git", "root"]).map_err(|error| {
            Error::new(
                ErrorKind::Config,
                format!(
                    "{} has no git store ({error}): the queue reads commits through git",
                    workspace.display()
                ),
            )
        })?;
        Ok(Self {
            workspace,
            git_dir,
            jj: true,
        })
    }

    /// The repository a path belongs to for `rune sign --tag` and
    /// `rune sign --amend`: a jj workspace when the path is in one, else a
    /// plain git checkout. A plain checkout has no jj, so the signer writes
    /// through git alone there.
    pub(crate) fn open_checkout(path: &Path) -> Result<Self, Error> {
        if let Ok(repo) = Self::open(path) {
            return Ok(repo);
        }
        let mut command = Command::new("git");
        command.arg("-C").arg(path).args([
            "rev-parse",
            "--path-format=absolute",
            "--show-toplevel",
            "--git-common-dir",
        ]);
        let output = pin_object_reads(&mut command)
            .output()
            .map_err(|error| Error::new(ErrorKind::Io, format!("cannot run git: {error}")))?;
        let located = String::from_utf8_lossy(&output.stdout);
        let mut lines = located.lines();
        let (true, Some(workspace), Some(git_dir)) =
            (output.status.success(), lines.next(), lines.next())
        else {
            return Err(Error::new(
                ErrorKind::Config,
                format!(
                    "{} is not inside a jj workspace or a git checkout",
                    path.display()
                ),
            ));
        };
        Ok(Self {
            workspace: canonical(Path::new(workspace)),
            git_dir: canonical(Path::new(git_dir)),
            jj: false,
        })
    }

    /// git in the checkout itself, for the two facts that belong to one
    /// checkout and not to the store: the branch that `HEAD` names and the
    /// commit a revision such as `HEAD` means there. Both are reads.
    fn checkout_git(&self) -> Command {
        let mut command = Command::new("git");
        command
            .arg("--no-pager")
            .arg("-C")
            .arg(&self.workspace)
            .env("GIT_TERMINAL_PROMPT", "0");
        for variable in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE"] {
            command.env_remove(variable);
        }
        pin_object_reads(&mut command);
        command
    }

    /// The branch `HEAD` names in the checkout, `None` when `HEAD` is
    /// detached, as it always is in a jj workspace.
    pub(crate) fn current_branch(&self) -> Result<Option<String>, Error> {
        let output = self
            .checkout_git()
            .args(["symbolic-ref", "--quiet", "--short", "HEAD"])
            .output()
            .map_err(|error| Error::new(ErrorKind::Io, format!("cannot run git: {error}")))?;
        let branch = String::from_utf8_lossy(&output.stdout).trim().to_string();
        Ok((output.status.success() && !branch.is_empty()).then_some(branch))
    }

    /// The commit a revision names in the checkout, such as `HEAD` or
    /// `HEAD~1`, `None` when git resolves nothing there. A revision that
    /// starts with a hyphen is no revision.
    pub(crate) fn checkout_commit(&self, revision: &str) -> Result<Option<String>, Error> {
        if revision.is_empty() || revision.starts_with('-') {
            return Ok(None);
        }
        let output = self
            .checkout_git()
            .args(["rev-parse", "--verify", "--quiet"])
            .arg(format!("{revision}^{{commit}}"))
            .output()
            .map_err(|error| Error::new(ErrorKind::Io, format!("cannot run git: {error}")))?;
        if !output.status.success() {
            return Ok(None);
        }
        Ok(Some(
            String::from_utf8_lossy(&output.stdout).trim().to_string(),
        ))
    }

    /// The identity requests and locks are keyed by: shared by every
    /// workspace of one repository.
    pub(crate) fn key(&self) -> String {
        self.git_dir.to_string_lossy().into_owned()
    }

    /// The bookmark's head, or `None` when the bookmark does not exist. jj
    /// exports its bookmarks to git refs first, and refuses to export a
    /// conflicted one, which the queue refuses in turn.
    pub(crate) fn head(&self, bookmark: &str) -> Result<Option<Head>, Error> {
        self.export(Some(bookmark))?;
        let Some(commit) = self.resolve(bookmark)? else {
            return Ok(None);
        };
        self.head_at(&commit).map(Some)
    }

    /// The commit a session names for a tag: a commit id, in full or as a
    /// prefix of seven or more characters, or else a bookmark. `None` when
    /// neither resolves. The bookmarks are exported first, so a bookmark
    /// names the head jj has now. Nothing else is read as a revision: `HEAD`
    /// names no commit of the session's in a store that several workspaces
    /// share.
    pub(crate) fn named_commit(&self, revision: &str) -> Result<Option<String>, Error> {
        self.export(None)?;
        let is_id =
            (7..=40).contains(&revision.len()) && revision.chars().all(|c| c.is_ascii_hexdigit());
        if is_id && let Some(commit) = self.rev_parse(revision)? {
            return Ok(Some(commit));
        }
        self.rev_parse(&format!("refs/heads/{revision}"))
    }

    /// The commit a tag request names, while the store holds it and a
    /// bookmark or a remote-tracking ref still reaches it. `None` once the
    /// commit is gone: a rewrite, as signing it in place makes, leaves the
    /// old object in the store and takes every ref off it.
    pub(crate) fn tag_commit(&self, commit: &str) -> Result<Option<Head>, Error> {
        self.export(None)?;
        if self.rev_parse(commit)?.is_none() || !self.reachable(commit)? {
            return Ok(None);
        }
        self.head_at(commit).map(Some)
    }

    /// Whether a bookmark or a remote-tracking ref reaches `commit`.
    fn reachable(&self, commit: &str) -> Result<bool, Error> {
        let listing = self.git_stdout(&[
            "for-each-ref",
            "--count=1",
            "--format=%(refname)",
            "--contains",
            commit,
            "refs/heads/",
            "refs/remotes/",
        ])?;
        Ok(!listing.trim().is_empty())
    }

    /// The object a tag's ref names, unpeeled, or `None` when the tag does
    /// not exist: a tag object for an annotated tag, a commit for a
    /// lightweight one.
    pub(crate) fn tag_object(&self, name: &str) -> Result<Option<String>, Error> {
        let output = self
            .git()
            .args(["rev-parse", "--verify", "--quiet"])
            .arg(format!("refs/tags/{name}"))
            .output()
            .map_err(|error| Error::new(ErrorKind::Io, format!("cannot run git: {error}")))?;
        if !output.status.success() {
            return Ok(None);
        }
        Ok(Some(
            String::from_utf8_lossy(&output.stdout).trim().to_string(),
        ))
    }

    /// Whether git accepts `name` as a tag name. A name that starts with a
    /// hyphen is refused too, because a command line would read it as an
    /// option.
    pub(crate) fn valid_tag_name(&self, name: &str) -> Result<bool, Error> {
        if name.is_empty() || name.starts_with('-') {
            return Ok(false);
        }
        let status = self
            .git()
            .args(["check-ref-format", &format!("refs/tags/{name}")])
            .status()
            .map_err(|error| Error::new(ErrorKind::Io, format!("cannot run git: {error}")))?;
        Ok(status.success())
    }

    /// The identity and signature state of one commit, by its id.
    pub(crate) fn head_at(&self, commit: &str) -> Result<Head, Error> {
        let raw = self.cat_commit(commit)?;
        let mut identity = parse_commit(commit, &raw)?;
        identity.parents = identity
            .parents
            .iter()
            .map(|parent| Ok(parse_commit(parent, &self.cat_commit(parent)?)?.change_id))
            .collect::<Result<Vec<_>, Error>>()?;
        Ok(Head {
            identity,
            signed: has_signature(&raw),
        })
    }

    /// The commits `head` adds above `base`, oldest first: what a direct
    /// push of `head` would add to the branch `base` names.
    pub(crate) fn range(&self, base: &str, head: &str) -> Result<Vec<String>, Error> {
        let listing = self.git_stdout(&[
            "rev-list",
            "--reverse",
            "--topo-order",
            &format!("{base}..{head}"),
        ])?;
        Ok(listing
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(str::to_string)
            .collect())
    }

    /// Export jj's bookmarks to git refs. With a bookmark named, a refusal
    /// to export that one is an error.
    fn export(&self, bookmark: Option<&str>) -> Result<(), Error> {
        if !self.jj {
            return Ok(());
        }
        let output = jj(&self.workspace)
            .args(["git", "export"])
            .output()
            .map_err(|error| Error::new(ErrorKind::Io, format!("cannot run jj: {error}")))?;
        let stderr = String::from_utf8_lossy(&output.stderr);
        if let Some(bookmark) = bookmark
            && export_refused(&stderr, bookmark)
        {
            return Err(Error::new(
                ErrorKind::Config,
                format!("{bookmark} is conflicted: resolve the bookmark first"),
            ));
        }
        if !output.status.success() {
            return Err(Error::new(
                ErrorKind::Io,
                format!(
                    "jj git export failed in {}: {}",
                    self.workspace.display(),
                    stderr.trim()
                ),
            ));
        }
        Ok(())
    }

    fn resolve(&self, bookmark: &str) -> Result<Option<String>, Error> {
        let output = self
            .git()
            .args(["rev-parse", "--verify", "--quiet"])
            .arg(format!("refs/heads/{bookmark}^{{commit}}"))
            .output()
            .map_err(|error| Error::new(ErrorKind::Io, format!("cannot run git: {error}")))?;
        if !output.status.success() {
            return Ok(None);
        }
        Ok(Some(
            String::from_utf8_lossy(&output.stdout).trim().to_string(),
        ))
    }

    fn cat_commit(&self, commit: &str) -> Result<String, Error> {
        self.git_stdout(&["cat-file", "commit", commit])
    }

    /// A commit's identity with its parents as commit ids, straight from
    /// the object: what the signing program matches each payload against.
    pub(crate) fn commit(&self, commit: &str) -> Result<Identity, Error> {
        parse_commit(commit, &self.cat_commit(commit)?)
    }

    /// The commit id a revision names, or `None` when git cannot resolve it.
    pub(crate) fn rev_parse(&self, revision: &str) -> Result<Option<String>, Error> {
        let output = self
            .git()
            .args(["rev-parse", "--verify", "--quiet"])
            .arg(format!("{revision}^{{commit}}"))
            .output()
            .map_err(|error| Error::new(ErrorKind::Io, format!("cannot run git: {error}")))?;
        if !output.status.success() {
            return Ok(None);
        }
        Ok(Some(
            String::from_utf8_lossy(&output.stdout).trim().to_string(),
        ))
    }

    /// The remote-tracking head of a bookmark, when the remote has one.
    pub(crate) fn remote_head(
        &self,
        remote: &str,
        bookmark: &str,
    ) -> Result<Option<String>, Error> {
        self.rev_parse(&format!("refs/remotes/{remote}/{bookmark}"))
    }

    /// The remote-tracking ref of the protected branch: the first of
    /// `main`, `master`, `trunk` the remote has. `KEYS` and the base of a
    /// range come from here, never from the working tree.
    pub(crate) fn protected_ref(&self, remote: &str) -> Result<String, Error> {
        for name in PROTECTED {
            let reference = format!("refs/remotes/{remote}/{name}");
            if self.rev_parse(&reference)?.is_some() {
                return Ok(reference);
            }
        }
        Err(Error::new(
            ErrorKind::Config,
            format!(
                "no refs/remotes/{remote}/{{main,master,trunk}} in {}: fetch {remote} first",
                self.workspace.display()
            ),
        ))
    }

    /// A file's bytes at a ref, `None` when the ref has no such path.
    pub(crate) fn blob(&self, reference: &str, path: &str) -> Result<Option<Vec<u8>>, Error> {
        let output = self
            .git()
            .args(["cat-file", "blob", &format!("{reference}:{path}")])
            .output()
            .map_err(|error| Error::new(ErrorKind::Io, format!("cannot run git: {error}")))?;
        if !output.status.success() {
            return Ok(None);
        }
        Ok(Some(output.stdout))
    }

    /// `git tag --sign <name> <commit>`: an annotated tag whose message is
    /// its name, signed with the owner's gpg program and key. The gpg
    /// settings are pinned on the command line and no hook of the
    /// repository runs. Session identity overrides never reach the tagger
    /// line. git refuses a tag that exists. Without a key in the owner's
    /// settings git picks the key itself, and the verification against
    /// `KEYS` that follows is what refuses a foreign one.
    pub(crate) fn sign_tag(
        &self,
        name: &str,
        commit: &str,
        signing: &Signing,
    ) -> Result<SignOutcome, Error> {
        let hooks = tempfile::tempdir().map_err(|error| {
            Error::new(ErrorKind::Io, format!("cannot make a temp dir: {error}"))
        })?;
        let mut command = self.hookless_git(hooks.path());
        for variable in super::super::IDENTITY_OVERRIDES {
            command.env_remove(variable);
        }
        for setting in signing.git_overrides() {
            command.arg("-c").arg(setting);
        }
        // The tagger is the owner. A name or an address in the repository's
        // config is the session's, so the owner's own git config wins when
        // it names one.
        for key in ["user.name", "user.email"] {
            if let Some(value) = owner_git_setting(key) {
                command.arg("-c").arg(format!("{key}={value}"));
            }
        }
        // Each value is joined to its option, so git reads none of them as
        // an option of its own.
        command
            .args(["tag", "--sign"])
            .arg(format!("--message={name}"));
        if let Some(key) = &signing.key {
            command.arg(format!("--local-user={key}"));
        }
        let output = command
            .arg(name)
            .arg(commit)
            .stdin(Stdio::inherit())
            .output()
            .map_err(|error| Error::new(ErrorKind::Io, format!("cannot run git: {error}")))?;
        Ok(classify_sign_output(
            output.status.success(),
            &String::from_utf8_lossy(&output.stderr),
        ))
    }

    /// Remove a tag's ref while it still names `object`, with no hook of
    /// the repository: how the queue takes back a tag it wrote and could
    /// not verify.
    pub(crate) fn delete_tag(&self, name: &str, object: &str) -> Result<(), Error> {
        let hooks = tempfile::tempdir().map_err(|error| {
            Error::new(ErrorKind::Io, format!("cannot make a temp dir: {error}"))
        })?;
        let output = self
            .hookless_git(hooks.path())
            .args(["update-ref", "-d", &format!("refs/tags/{name}"), object])
            .output()
            .map_err(|error| Error::new(ErrorKind::Io, format!("cannot run git: {error}")))?;
        if output.status.success() {
            return Ok(());
        }
        Err(Error::new(
            ErrorKind::Io,
            format!(
                "git update-ref -d refs/tags/{name} failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ),
        ))
    }

    /// Whether `object` is a tag object, which an annotated tag's ref names.
    pub(crate) fn is_tag_object(&self, object: &str) -> Result<bool, Error> {
        Ok(self.git_stdout(&["cat-file", "-t", object])?.trim() == "tag")
    }

    /// `git push <url> <object>:refs/tags/<name>`, that one ref and
    /// nothing else, never forced: a remote that already has the tag
    /// refuses it. The push names the tag object the queue verified, by its
    /// id, so a ref that another session moved after the check changes
    /// nothing that is sent. The push goes to the URL the owner saw,
    /// through the transport git, and stdio is inherited so ssh can
    /// prompt. Three push settings are overridden, because the owner
    /// approved one tag. `push.followTags` would send every annotated tag
    /// the commit reaches. `push.gpgSign` would sign a push certificate.
    /// `push.recurseSubmodules` would push the commits of submodules.
    pub(crate) fn push_tag(&self, url: &str, name: &str, object: &str) -> Result<(), Error> {
        let status = self
            .transport()?
            .git()
            .args([
                "push",
                "--no-follow-tags",
                "--no-signed",
                "--recurse-submodules=no",
                url,
            ])
            .arg(format!("{object}:refs/tags/{name}"))
            .status()
            .map_err(|error| Error::new(ErrorKind::Io, format!("cannot run git: {error}")))?;
        if status.success() {
            return Ok(());
        }
        Err(Error::new(
            ErrorKind::Io,
            format!("git push of tag {name} to {url} failed"),
        ))
    }

    /// A signed copy of `commit`: the same tree, parents, author, and
    /// message, with the owner as committer and the owner's signature. The
    /// copy is written with `git commit-tree` in the transport git, so no
    /// index, work tree, hook, filter, or config of the repository takes
    /// part, and the gpg program and key are the owner's. The new object
    /// lands in the repository's object store with no ref on it. Returns
    /// what the signing reported, and the id of the copy when it signed.
    pub(crate) fn signed_copy(
        &self,
        commit: &str,
        signing: &Signing,
    ) -> Result<(SignOutcome, Option<String>), Error> {
        let raw = self.cat_commit(commit)?;
        let source = RawCommit::parse(&raw).map_err(|reason| {
            Error::new(
                ErrorKind::Config,
                format!("commit {}: {reason}", short(commit)),
            )
        })?;
        // The transport's git directory lives as long as this binding.
        let transport = self.transport()?;
        let mut command = transport.git();
        for variable in super::super::IDENTITY_OVERRIDES {
            command.env_remove(variable);
        }
        command
            .env("GIT_AUTHOR_NAME", &source.author_name)
            .env("GIT_AUTHOR_EMAIL", &source.author_email)
            .env("GIT_AUTHOR_DATE", &source.author_date);
        for setting in signing.git_overrides() {
            command.arg("-c").arg(setting);
        }
        command.args(["commit-tree", &source.tree]);
        for parent in &source.parents {
            command.args(["-p", parent]);
        }
        command.arg(match &signing.key {
            Some(key) => format!("-S{key}"),
            None => "-S".to_string(),
        });
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| Error::new(ErrorKind::Io, format!("cannot run git: {error}")))?;
        if let Some(mut stdin) = child.stdin.take() {
            use std::io::Write as _;
            // A git that exits early closes its end; its status says why.
            let _ = stdin.write_all(source.message.as_bytes());
        }
        let output = child
            .wait_with_output()
            .map_err(|error| Error::new(ErrorKind::Io, format!("cannot run git: {error}")))?;
        let outcome = classify_sign_output(
            output.status.success(),
            &String::from_utf8_lossy(&output.stderr),
        );
        let copy = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let copy = (outcome == SignOutcome::Signed && !copy.is_empty()).then_some(copy);
        Ok((outcome, copy))
    }

    /// Move a branch from `old` to `new` as one compare-and-swap, with no
    /// hook of the repository.
    pub(crate) fn move_branch(&self, branch: &str, new: &str, old: &str) -> Result<(), Error> {
        self.update_ref(&format!("refs/heads/{branch}"), new, Some(old))
    }

    /// Record what `remote` holds for `branch` now, after a push put it
    /// there: the next lease starts from this value.
    pub(crate) fn set_remote_head(
        &self,
        remote: &str,
        branch: &str,
        commit: &str,
    ) -> Result<(), Error> {
        self.update_ref(&format!("refs/remotes/{remote}/{branch}"), commit, None)
    }

    /// `git update-ref <reference> <new> [<old>]` with no hook of the
    /// repository.
    fn update_ref(&self, reference: &str, new: &str, old: Option<&str>) -> Result<(), Error> {
        let hooks = tempfile::tempdir().map_err(|error| {
            Error::new(ErrorKind::Io, format!("cannot make a temp dir: {error}"))
        })?;
        let mut command = self.hookless_git(hooks.path());
        command.args(["update-ref", reference, new]);
        if let Some(old) = old {
            command.arg(old);
        }
        let output = command
            .output()
            .map_err(|error| Error::new(ErrorKind::Io, format!("cannot run git: {error}")))?;
        if output.status.success() {
            return Ok(());
        }
        Err(Error::new(
            ErrorKind::Io,
            format!(
                "git update-ref {reference} failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ),
        ))
    }

    /// `git push <url> <commit>:refs/heads/<branch>` through the transport
    /// git, under a lease: the push replaces `expected`, the commit the
    /// remote held at the last fetch, or creates the branch when `expected`
    /// is `None`. A remote that moved in between refuses it.
    pub(crate) fn push_branch(
        &self,
        url: &str,
        branch: &str,
        commit: &str,
        expected: Option<&str>,
    ) -> Result<(), Error> {
        let status = self
            .transport()?
            .git()
            .args([
                "push",
                "--no-follow-tags",
                "--no-signed",
                "--recurse-submodules=no",
            ])
            .arg(format!(
                "--force-with-lease=refs/heads/{branch}:{}",
                expected.unwrap_or("")
            ))
            .arg(url)
            .arg(format!("{commit}:refs/heads/{branch}"))
            .status()
            .map_err(|error| Error::new(ErrorKind::Io, format!("cannot run git: {error}")))?;
        if status.success() {
            return Ok(());
        }
        Err(Error::new(
            ErrorKind::Io,
            format!("git push of {branch} to {url} failed"),
        ))
    }

    /// `git` with the hooks directory pinned to an empty one, so a ref
    /// write runs no hook the repository names.
    fn hookless_git(&self, hooks: &Path) -> Command {
        let mut command = self.git();
        command
            .arg("-c")
            .arg(format!("core.hooksPath={}", hooks.display()));
        command
    }

    /// The git that talks to a remote for the owner: see `Transport`.
    fn transport(&self) -> Result<Transport, Error> {
        let located = self.git_stdout(&[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "objects",
            "--git-path",
            "shallow",
            "--show-object-format",
        ])?;
        let mut lines = located.lines();
        let (Some(objects), Some(shallow), Some(format)) =
            (lines.next(), lines.next(), lines.next())
        else {
            return Err(Error::new(
                ErrorKind::Io,
                format!(
                    "git did not name the object store of {}",
                    self.git_dir.display()
                ),
            ));
        };
        Transport::create(
            Path::new(objects),
            Path::new(shallow),
            format,
            &self.workspace,
        )
    }

    /// The values the config holds for `key`, in order. The values are
    /// data to show and to check, never a setting a transport reads.
    fn config_values(&self, key: &str) -> Result<Vec<String>, Error> {
        let output = self
            .git()
            .args(["config", "--get-all", key])
            .output()
            .map_err(|error| Error::new(ErrorKind::Io, format!("cannot run git: {error}")))?;
        Ok(String::from_utf8_lossy(&output.stdout)
            .lines()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
            .collect())
    }

    /// The one URL a push to `remote` goes to, as the repository's config
    /// records it: `pushurl` when it is set, else `url`. The caller shows
    /// this URL to the owner and hands the same text to the push, so
    /// nothing rewrites the destination after the owner saw it. No
    /// `insteadOf` rule of the repository applies. The refusal text says
    /// why a remote has no single destination.
    pub(crate) fn push_destination(&self, remote: &str) -> Result<Result<String, String>, Error> {
        let mut urls = self.config_values(&format!("remote.{remote}.pushurl"))?;
        if urls.is_empty() {
            urls = self.config_values(&format!("remote.{remote}.url"))?;
        }
        Ok(match urls.as_slice() {
            [url] => usable_url(remote, url),
            [] => Err(format!(
                "no remote {remote} in {}: a signed tag is pushed to {remote}",
                self.workspace.display()
            )),
            several => Err(format!(
                "{remote} has {} push URLs: the queue pushes a tag to one",
                several.len()
            )),
        })
    }

    /// The URL a fetch from `remote` reads: the first `url` of the remote,
    /// as git itself picks it.
    fn fetch_source(&self, remote: &str) -> Result<String, String> {
        let urls = self
            .config_values(&format!("remote.{remote}.url"))
            .map_err(|error| error.to_string())?;
        match urls.first() {
            Some(url) => usable_url(remote, url),
            None => Err(format!(
                "no remote {remote} in {}",
                self.workspace.display()
            )),
        }
    }

    /// The object the tag `name` names at `url`, `None` when that
    /// repository has no such tag, read through the transport git. An
    /// unreachable remote is an error text: the push would fail the same
    /// way after the key.
    pub(crate) fn remote_tag(&self, url: &str, name: &str) -> Result<Option<String>, String> {
        let reference = format!("refs/tags/{name}");
        let output = self
            .transport()
            .map_err(|error| error.to_string())?
            .git()
            .args(["ls-remote", "--refs", url, &reference])
            .output()
            .map_err(|error| format!("cannot run git: {error}"))?;
        if !output.status.success() {
            return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
        }
        Ok(String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter_map(|line| line.split_once('\t'))
            .find(|(_, listed)| *listed == reference)
            .map(|(object, _)| object.to_string()))
    }

    /// Fetch the protected branch from the URL of `remote` through the
    /// transport git, then move the remote-tracking ref onto what arrived,
    /// so `KEYS` is read as the forge has it now and a rotated key is
    /// honored. The forge may be unreachable when the owner signs, so a
    /// failed fetch is reported and the last-fetched ref stands: the
    /// signature is then checked against the older `KEYS`.
    pub(crate) fn refresh_protected(&self, remote: &str, reference: &str) -> Result<(), String> {
        let Some(name) = reference.strip_prefix(&format!("refs/remotes/{remote}/")) else {
            return Err(format!(
                "{reference} is not a remote-tracking ref of {remote}"
            ));
        };
        let url = self.fetch_source(remote)?;
        let transport = self.transport().map_err(|error| error.to_string())?;
        // The transport git starts at the commit the repository has, so the
        // remote sends only what is new.
        let known = self
            .rev_parse(reference)
            .map_err(|error| error.to_string())?;
        if let Some(known) = &known {
            transport
                .set_ref(Transport::FETCHED, known)
                .map_err(|error| error.to_string())?;
        }
        let refspec = format!("+refs/heads/{name}:{}", Transport::FETCHED);
        let output = transport
            .git()
            .args([
                "fetch",
                "--no-tags",
                "--no-write-fetch-head",
                "--no-auto-maintenance",
                "--quiet",
                &url,
                &refspec,
            ])
            .output()
            .map_err(|error| format!("cannot run git: {error}"))?;
        if !output.status.success() {
            return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
        }
        let fetched = transport.read_ref(Transport::FETCHED)?;
        if known.as_deref() == Some(fetched.as_str()) {
            return Ok(());
        }
        self.update_ref(reference, &fetched, None)
            .map_err(|error| error.to_string())
    }

    /// Let jj read the git refs again, so it knows a tag git wrote.
    pub(crate) fn import(&self) -> Result<(), Error> {
        if !self.jj {
            return Ok(());
        }
        let output = jj(&self.workspace)
            .args(["git", "import"])
            .output()
            .map_err(|error| Error::new(ErrorKind::Io, format!("cannot run jj: {error}")))?;
        if output.status.success() {
            return Ok(());
        }
        Err(Error::new(
            ErrorKind::Io,
            format!(
                "jj git import failed in {}: {}",
                self.workspace.display(),
                String::from_utf8_lossy(&output.stderr).trim()
            ),
        ))
    }

    /// Whether `ancestor` is a proper ancestor of `descendant`.
    pub(crate) fn is_ancestor(&self, ancestor: &str, descendant: &str) -> Result<bool, Error> {
        if ancestor == descendant {
            return Ok(false);
        }
        let status = self
            .git()
            .args(["merge-base", "--is-ancestor", ancestor, descendant])
            .stderr(Stdio::null())
            .status()
            .map_err(|error| Error::new(ErrorKind::Io, format!("cannot run git: {error}")))?;
        match status.code() {
            Some(0) => Ok(true),
            Some(1) => Ok(false),
            _ => Err(Error::new(
                ErrorKind::Io,
                format!("git cannot compare {ancestor} and {descendant}"),
            )),
        }
    }

    /// The owner's gpg verdict on a commit's signature, through the same
    /// `git verify-commit --raw` path as `rune sign --verify`, with the gpg
    /// program pinned so the repository's git config cannot name another.
    pub(crate) fn verify(&self, commit: &str, signing: &Signing) -> Result<Verdict, Error> {
        self.verify_object("verify-commit", commit, signing)
    }

    /// The owner's gpg verdict on a tag object's signature, through
    /// `git verify-tag --raw` with the same pins. The tag is named by its
    /// object id, so no ref can stand in for it.
    pub(crate) fn verify_tag(&self, object: &str, signing: &Signing) -> Result<Verdict, Error> {
        self.verify_object("verify-tag", object, signing)
    }

    fn verify_object(&self, verb: &str, object: &str, signing: &Signing) -> Result<Verdict, Error> {
        let mut command = self.git();
        for setting in signing.git_overrides() {
            command.arg("-c").arg(setting);
        }
        let output = command
            .args([verb, "--raw", object])
            .output()
            .map_err(|error| Error::new(ErrorKind::Io, format!("cannot run git: {error}")))?;
        let raw = String::from_utf8_lossy(&output.stderr);
        let fingerprints = super::super::verified_status_output(output.status.success(), &raw)
            .and_then(|status| super::super::signature_fingerprints(&status));
        Ok(match fingerprints {
            Some(fingerprints) => Verdict::Good(fingerprints),
            None => Verdict::Rejected(
                raw.lines()
                    .filter_map(|line| line.strip_prefix("[GNUPG:] "))
                    .find(|status| !status.starts_with("NEWSIG"))
                    .unwrap_or("no signature status")
                    .to_string(),
            ),
        })
    }

    /// `jj sign -r <commits>` with the owner's settings pinned. Every commit
    /// is named as `commit_id("<id>")`, which no bookmark or tag can
    /// redirect, and a `commit_id` alias in any config file jj reads is
    /// refused first. The behavior is pinned to `drop`, so the rewrite of
    /// descendants signs nothing: a descendant that was signed is queued
    /// again and signed in its turn. The gpg program is pinned to the shim
    /// of `shim.rs`, which holds the named identities and refuses any
    /// payload that is not the rewrite of one before the owner's gpg runs,
    /// so an alias the guard did not see, or a jj that resolves one
    /// differently, signs nothing outside the set and fails the run. After
    /// a run, the commits the operation kept are compared with the named
    /// set once more, as a report: the owner sees a rewrite that was not
    /// expected, and nothing is undone.
    pub(crate) fn sign(&self, commits: &[String], signing: &Signing) -> Result<SignOutcome, Error> {
        if !self.jj {
            return Err(Error::new(
                ErrorKind::Config,
                format!(
                    "{} is not a jj workspace: the queue signs through jj",
                    self.workspace.display()
                ),
            ));
        }
        if let Err(reason) = commit_id_alias_check(&self.workspace)? {
            return Ok(SignOutcome::Failed(reason));
        }
        let named = commits
            .iter()
            .map(|commit| self.commit(commit))
            .collect::<Result<Vec<_>, Error>>()?;
        let kept_before = self.kept()?;
        let shim = super::shim::Run::create(&signing.program, named.clone())?;
        let pinned = Signing {
            program: shim.program().to_string_lossy().into_owned(),
            key: signing.key.clone(),
        };
        let mut command = jj(&self.workspace);
        for setting in pinned.overrides() {
            command.arg("--config").arg(setting);
        }
        let output = command
            .args(["sign", "-r", &commit_id_revset(commits)])
            .stdin(Stdio::inherit())
            .output()
            .map_err(|error| Error::new(ErrorKind::Io, format!("cannot run jj: {error}")));
        let state = shim.finish()?;
        let output = output?;
        if let Some(reason) = state.refused {
            return Ok(SignOutcome::Refused(reason));
        }
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        let outcome = classify_sign_output(output.status.success(), &stderr);
        if outcome != SignOutcome::Signed {
            return Ok(outcome);
        }
        let mut written = Vec::new();
        for commit in self.kept()?.difference(&kept_before) {
            let raw = self.cat_commit(commit)?;
            written.push((parse_commit(commit, &raw)?, has_signature(&raw)));
        }
        if let Err(reason) = signed_exactly(&named, &written) {
            eprintln!(
                "note: after the run, {reason}; every signature came through the shim, so look at jj op log before you push"
            );
        }
        Ok(SignOutcome::Signed)
    }

    /// The commit ids under `refs/jj/keep/`, which jj writes for every
    /// commit it creates. The refs go through no template or revset, so no
    /// alias can shape them.
    fn kept(&self) -> Result<HashSet<String>, Error> {
        let listing = self.git_stdout(&["for-each-ref", "--format=%(refname)", "refs/jj/keep/"])?;
        Ok(listing
            .lines()
            .filter_map(|line| line.trim().strip_prefix("refs/jj/keep/"))
            .map(str::to_string)
            .collect())
    }

    /// git on the store, reading the stored objects alone: a `refs/replace`
    /// entry would otherwise put another commit's content, and an
    /// `info/grafts` line another parent list, behind the id the queue
    /// reads, shows, lists, and verifies, while jj signs the stored one.
    fn git(&self) -> Command {
        let mut command = Command::new("git");
        command
            .arg("--no-pager")
            .arg("--git-dir")
            .arg(&self.git_dir)
            .env("GIT_TERMINAL_PROMPT", "0");
        pin_object_reads(&mut command);
        command
    }

    fn git_stdout(&self, args: &[&str]) -> Result<String, Error> {
        let output = self
            .git()
            .args(args)
            .output()
            .map_err(|error| Error::new(ErrorKind::Io, format!("cannot run git: {error}")))?;
        if !output.status.success() {
            return Err(Error::new(
                ErrorKind::Io,
                format!(
                    "git {} failed: {}",
                    args.join(" "),
                    String::from_utf8_lossy(&output.stderr).trim()
                ),
            ));
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }
}

/// The protocols the transport git speaks, whatever a config says. A URL
/// of any other kind, such as `ext::<command>` or `<helper>::<address>`,
/// would start a program that the URL names.
const TRANSPORT_PROTOCOLS: &str = "file:git:http:https:ssh";

/// A URL the transport git can take as an argument. The URL comes from the
/// repository's config, which a session can write, so a value that git
/// would read as an option is refused.
fn usable_url(remote: &str, url: &str) -> Result<String, String> {
    if url.starts_with('-') {
        return Err(format!(
            "the URL of {remote} starts with a hyphen, and git would read it as an option"
        ));
    }
    Ok(url.to_string())
}

/// The git that lists, fetches from, and pushes to a remote for the owner.
///
/// The repository's git config is the session's, and git reads many
/// transport settings from it: the program for each side of a connection
/// (`remote.<name>.uploadpack` and `receivepack`), URL rewrites
/// (`url.<base>.insteadOf`), proxies, TLS checks, and more with every git
/// release. A pin for each key would always be one key behind. So the
/// transport git does not run in the repository at all. It runs in a git
/// directory of its own that holds no config of the session, with the
/// repository's object store as its object store. It reads the owner's
/// system and user config and nothing else. Every remote is an explicit
/// URL, so no `remote.<name>` section applies either.
pub(crate) struct Transport {
    /// The git directory: `HEAD`, `config`, `refs/`, and an empty `hooks/`.
    dir: tempfile::TempDir,
    /// The repository's object store. A fetch writes into it.
    objects: PathBuf,
    /// Where git runs, so a relative path in a URL means what it means in
    /// the workspace.
    workspace: PathBuf,
}

impl Transport {
    /// The one ref of the transport's git directory: where a fetch puts
    /// what it read.
    pub(crate) const FETCHED: &'static str = "refs/rune/fetched";

    fn create(
        objects: &Path,
        shallow: &Path,
        object_format: &str,
        workspace: &Path,
    ) -> Result<Self, Error> {
        let io = |what: &str, error: std::io::Error| {
            Error::new(
                ErrorKind::Io,
                format!("cannot {what} for the transport git: {error}"),
            )
        };
        let dir = tempfile::tempdir().map_err(|error| io("make a directory", error))?;
        for folder in ["refs", "objects", "hooks"] {
            std::fs::create_dir_all(dir.path().join(folder))
                .map_err(|error| io("make a directory", error))?;
        }
        std::fs::write(dir.path().join("HEAD"), "ref: refs/heads/main\n")
            .map_err(|error| io("write HEAD", error))?;
        // The object format must be the repository's, or git cannot read
        // the object store.
        let config = if object_format.trim() == "sha1" {
            "[core]\n\trepositoryformatversion = 0\n\tbare = true\n".to_string()
        } else {
            format!(
                "[core]\n\trepositoryformatversion = 1\n\tbare = true\n[extensions]\n\tobjectformat = {}\n",
                object_format.trim()
            )
        };
        std::fs::write(dir.path().join("config"), config)
            .map_err(|error| io("write the config", error))?;
        // A shallow repository names its boundary in this file, and git
        // must know the boundary to walk the object store.
        if shallow.is_file() {
            std::fs::copy(shallow, dir.path().join("shallow"))
                .map_err(|error| io("copy the shallow file", error))?;
        }
        Ok(Self {
            dir,
            objects: objects.to_path_buf(),
            workspace: workspace.to_path_buf(),
        })
    }

    /// `git` on the transport's git directory. The settings that name a
    /// program are pinned as well, so the transport behaves the same
    /// whatever the owner's own config holds: no hooks, plain `ssh`, no
    /// askpass, no git proxy, and the system and user credential helpers.
    pub(crate) fn git(&self) -> Command {
        let mut command = Command::new("git");
        command
            .arg("--no-pager")
            .arg("--git-dir")
            .arg(self.dir.path())
            .current_dir(&self.workspace)
            .env("GIT_OBJECT_DIRECTORY", &self.objects)
            .env("GIT_ALLOW_PROTOCOL", TRANSPORT_PROTOCOLS)
            .env("GIT_TERMINAL_PROMPT", "0");
        // A variable that points git at another repository would bring
        // that repository's config or objects back.
        for variable in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_INDEX_FILE",
            "GIT_COMMON_DIR",
            "GIT_NAMESPACE",
            "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        ] {
            command.env_remove(variable);
        }
        pin_object_reads(&mut command);
        // The object store is the repository's, and this git directory
        // holds almost none of the repository's refs. An automatic gc
        // would judge the repository's objects unreachable and prune
        // them, so no transport command may start one.
        command
            .args(["-c", "gc.auto=0"])
            .args(["-c", "maintenance.auto=false"]);
        command
            .arg("-c")
            .arg(format!(
                "core.hooksPath={}",
                self.dir.path().join("hooks").display()
            ))
            .args(["-c", "core.sshCommand=ssh"])
            .args(["-c", "core.askPass="])
            .args(["-c", "core.gitProxy="])
            .args(["-c", "credential.helper="]);
        for helper in trusted_credential_helpers() {
            command.arg("-c").arg(helper);
        }
        // The credential for an HTTPS push when no trusted helper has one:
        // `gh auth git-credential`, named here for this one process, so no
        // machine-wide helper is needed or read.
        command.args(["-c", "credential.helper=!gh auth git-credential"]);
        command
    }

    /// Point `reference` of the transport's git directory at `commit`.
    fn set_ref(&self, reference: &str, commit: &str) -> Result<(), Error> {
        let path = self.dir.path().join(reference);
        let written = path
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::write(&path, format!("{commit}\n")));
        written.map_err(|error| {
            Error::new(
                ErrorKind::Io,
                format!("cannot write {reference} for the transport git: {error}"),
            )
        })
    }

    /// The commit `reference` of the transport's git directory names.
    fn read_ref(&self, reference: &str) -> Result<String, String> {
        let output = self
            .git()
            .args(["rev-parse", "--verify", "--quiet"])
            .arg(format!("{reference}^{{commit}}"))
            .output()
            .map_err(|error| format!("cannot run git: {error}"))?;
        if !output.status.success() {
            return Err(format!("the fetch left no commit at {reference}"));
        }
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
    }
}

/// The parts of a commit object that a signed copy keeps.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct RawCommit {
    pub tree: String,
    pub parents: Vec<String>,
    pub author_name: String,
    pub author_email: String,
    /// The author time as the object stores it: seconds and a zone.
    pub author_date: String,
    /// Every byte after the blank line that ends the headers.
    pub message: String,
}

impl RawCommit {
    /// Read a commit object. The copy is rebuilt from the fields above, so
    /// a commit with any other header is refused: the rewrite would drop
    /// it. A signature header is the one exception, because the copy gets
    /// a new signature.
    pub(crate) fn parse(raw: &str) -> Result<Self, String> {
        let (headers, message) = raw.split_once("\n\n").unwrap_or((raw, ""));
        let mut tree = None;
        let mut parents = Vec::new();
        let mut author = None;
        let mut in_signature = false;
        for line in headers.lines() {
            if line.starts_with(' ') {
                if in_signature {
                    continue;
                }
                return Err("a header continues in a way the signer does not read".to_string());
            }
            in_signature = false;
            let (name, value) = line.split_once(' ').unwrap_or((line, ""));
            match name {
                "tree" => tree = Some(value.to_string()),
                "parent" => parents.push(value.to_string()),
                "author" => author = Some(value),
                "committer" => {}
                "gpgsig" | "gpgsig-sha256" => in_signature = true,
                other => {
                    return Err(format!(
                        "the header `{other}` would not survive a signed copy"
                    ));
                }
            }
        }
        let tree = tree.ok_or("the object names no tree")?;
        let author = author.ok_or("the object names no author")?;
        let (open, close) = author
            .rfind('<')
            .zip(author.rfind('>'))
            .filter(|(open, close)| open < close)
            .ok_or("the author line has no address")?;
        Ok(Self {
            tree,
            parents,
            author_name: author[..open].trim().to_string(),
            author_email: author[open + 1..close].to_string(),
            author_date: author[close + 1..].trim().to_string(),
            message: message.to_string(),
        })
    }
}

impl Signing {
    /// The owner's settings for a repository: the user-scope jj config in
    /// a jj workspace, and the user-scope git config in a plain checkout.
    /// Neither comes from the repository.
    pub(crate) fn owner_of(repo: &Repo) -> Result<Self, Error> {
        if repo.jj {
            Self::owner(&repo.workspace)
        } else {
            Self::owner_from_git()
        }
    }

    /// The owner's git settings at the system and user scope, or the tool
    /// defaults. Only the gpg format is supported, as for jj.
    fn owner_from_git() -> Result<Self, Error> {
        let format = owner_git_setting("gpg.format").unwrap_or_else(|| "openpgp".to_string());
        if format != "openpgp" {
            return Err(Error::new(
                ErrorKind::Config,
                format!("rune sign signs with gpg, and the user-scope gpg.format is {format}"),
            ));
        }
        Ok(Self {
            program: owner_git_setting("gpg.openpgp.program")
                .or_else(|| owner_git_setting("gpg.program"))
                .unwrap_or_else(|| "gpg".to_string()),
            key: owner_git_setting("user.signingkey"),
        })
    }

    /// The owner's user-scope settings, or the tool defaults. Only the gpg
    /// backend is supported, because `KEYS` holds gpg fingerprints and the
    /// verification is gpg's.
    pub(crate) fn owner(workspace: &Path) -> Result<Self, Error> {
        let backend =
            user_setting(workspace, "signing.backend")?.unwrap_or_else(|| "gpg".to_string());
        if backend != "gpg" {
            return Err(Error::new(
                ErrorKind::Config,
                format!(
                    "the signing queue signs with the gpg backend, and signing.backend is {backend}"
                ),
            ));
        }
        Ok(Self {
            program: user_setting(workspace, "signing.backends.gpg.program")?
                .unwrap_or_else(|| "gpg".to_string()),
            key: user_setting(workspace, "signing.key")?,
        })
    }

    /// `-c` settings that pin the gpg program git signs and verifies with,
    /// so the repository's git config cannot name another.
    pub(crate) fn git_overrides(&self) -> [String; 3] {
        [
            format!("gpg.program={}", self.program),
            format!("gpg.openpgp.program={}", self.program),
            "gpg.format=openpgp".to_string(),
        ]
    }

    /// `--config` overrides that pin every signing setting `jj sign` reads.
    pub(crate) fn overrides(&self) -> Vec<String> {
        let mut overrides = vec![
            "signing.backend=\"gpg\"".to_string(),
            format!(
                "signing.backends.gpg.program={}",
                toml_string(&self.program)
            ),
            "signing.behavior=\"drop\"".to_string(),
        ];
        if let Some(key) = &self.key {
            overrides.push(format!("signing.key={}", toml_string(key)));
        }
        overrides
    }
}

/// A string value from the owner's user-scope config, `None` when unset.
/// The listing is rendered by a template, so the three keywords it uses
/// are checked against `template-aliases` first, through `jj config get`,
/// which renders nothing.
fn user_setting(workspace: &Path, key: &str) -> Result<Option<String>, Error> {
    refuse_listing_aliases(workspace)?;
    let output = jj(workspace)
        .args([
            "config",
            "list",
            "--user",
            "--include-overridden",
            key,
            "-T",
            LISTING,
        ])
        .output()
        .map_err(|error| Error::new(ErrorKind::Io, format!("cannot run jj: {error}")))?;
    Ok(user_value(&String::from_utf8_lossy(&output.stdout), key))
}

/// Refuse a `template-aliases` entry that shadows one of the keywords the
/// config listing templates use. `jj config get` renders nothing, so it is
/// safe to probe with.
fn refuse_listing_aliases(workspace: &Path) -> Result<(), Error> {
    for keyword in ["name", "value", "overridden", "path"] {
        let probe = jj(workspace)
            .args(["config", "get", &format!("template-aliases.{keyword}")])
            .output()
            .map_err(|error| Error::new(ErrorKind::Io, format!("cannot run jj: {error}")))?;
        if probe.status.success() {
            return Err(Error::new(
                ErrorKind::Config,
                format!(
                    "the jj config defines template-aliases.{keyword}, which changes what jj reports: unset it before signing"
                ),
            ));
        }
    }
    Ok(())
}

/// Fields split by the unit separator, records by the record separator,
/// with no template function a `template-aliases` entry could shadow.
const LISTING: &str = "name ++ \"\\x1f\" ++ value ++ \"\\x1f\" ++ overridden ++ \"\\x1e\"";

/// The revset that names every commit by id and nothing else: a bookmark,
/// tag, or alias named after an id cannot redirect `commit_id("<id>")`.
pub(crate) fn commit_id_revset(commits: &[String]) -> String {
    commits
        .iter()
        .map(|commit| format!("commit_id(\"{commit}\")"))
        .collect::<Vec<_>>()
        .join(" | ")
}

/// The refusal, if any, for a `revset-aliases` entry that redefines the
/// `commit_id` function in any config file jj reads. jj evaluates a
/// conditional scope against the running command, so `jj config list`
/// does not show an alias that is active only for `jj sign`. Every file is
/// parsed here, scopes included, and the files jj reports reading are
/// checked against the files read. A file that cannot be read or parsed
/// and a file jj reads that was not read refuse signing.
fn commit_id_alias_check(workspace: &Path) -> Result<Result<(), String>, Error> {
    refuse_listing_aliases(workspace)?;
    let files = config_files(workspace)?;
    for file in &files {
        let text = match std::fs::read_to_string(file) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => {
                return Ok(Err(format!(
                    "cannot read the jj config {}: {error}: the alias check needs every config file",
                    file.display()
                )));
            }
        };
        let table: toml::Table = match toml::from_str(&text) {
            Ok(table) => table,
            Err(error) => {
                return Ok(Err(format!(
                    "cannot parse the jj config {}: {}: the alias check needs every config file",
                    file.display(),
                    error.message()
                )));
            }
        };
        if let Some(alias) = shadowing_alias_in(&table) {
            return Ok(Err(format!(
                "the jj config {} defines revset alias {alias}, which redefines commit_id(): unset it before signing",
                file.display()
            )));
        }
    }
    let output = jj(workspace)
        .args(["config", "list", "--include-overridden", "-T", PATHS])
        .output()
        .map_err(|error| Error::new(ErrorKind::Io, format!("cannot run jj: {error}")))?;
    if !output.status.success() {
        return Ok(Err(format!(
            "cannot list the jj config files: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    let read: HashSet<PathBuf> = files.iter().map(|file| canonical(file)).collect();
    for path in String::from_utf8_lossy(&output.stdout)
        .split('\u{1e}')
        .map(|record| record.trim_matches('\n'))
        .filter(|path| !path.is_empty())
    {
        if !read.contains(&canonical(Path::new(path))) {
            return Ok(Err(format!(
                "jj reads the config file {path}, which the alias check did not: refusing to sign"
            )));
        }
    }
    let output = jj(workspace)
        .args(["config", "list", "revset-aliases", "-T", LISTING])
        .output()
        .map_err(|error| Error::new(ErrorKind::Io, format!("cannot run jj: {error}")))?;
    if let Some(alias) = shadowing_alias(&String::from_utf8_lossy(&output.stdout)) {
        return Ok(Err(format!(
            "the jj config defines revset alias {alias}, which redefines commit_id(): unset it before signing"
        )));
    }
    Ok(Ok(()))
}

/// The config file of every entry, one record per entry, empty for an
/// entry that comes from the command line or the environment.
const PATHS: &str = "path ++ \"\\x1e\"";

/// Every config file jj reads for the workspace, in jj's order: the user
/// files, or the files `JJ_CONFIG` names in their place, then the system
/// files, then the repository and workspace files jj names itself. A file
/// that does not exist is listed, and skipped when read.
fn config_files(workspace: &Path) -> Result<Vec<PathBuf>, Error> {
    let mut files = Vec::new();
    if let Some(list) = std::env::var_os("JJ_CONFIG") {
        for entry in std::env::split_paths(&list) {
            if entry.as_os_str().is_empty() {
                continue;
            }
            if entry.is_dir() {
                files.extend(toml_files_in(&entry)?);
            } else {
                files.push(entry);
            }
        }
    } else {
        if let Some(home) = std::env::var_os("HOME")
            .map(PathBuf::from)
            .filter(|home| !home.as_os_str().is_empty())
        {
            files.push(home.join(".jjconfig.toml"));
            let platform = std::env::var_os("XDG_CONFIG_HOME")
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
                .unwrap_or_else(|| home.join(".config"));
            files.push(platform.join("jj").join("config.toml"));
            files.extend(toml_files_in(&platform.join("jj").join("conf.d"))?);
        }
        files.push(PathBuf::from("/etc/jj/config.toml"));
        files.extend(toml_files_in(Path::new("/etc/jj/conf.d"))?);
    }
    for scope in ["--repo", "--workspace"] {
        files.push(jj_path(workspace, &["config", "path", scope])?);
    }
    Ok(files)
}

/// The `*.toml` entries directly in `dir`, in lexicographic order, none
/// when the directory does not exist.
fn toml_files_in(dir: &Path) -> Result<Vec<PathBuf>, Error> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => {
            return Err(Error::new(
                ErrorKind::Io,
                format!("cannot read {}: {error}", dir.display()),
            ));
        }
    };
    let mut files = Vec::new();
    for entry in entries {
        let path = entry
            .map_err(|error| {
                Error::new(
                    ErrorKind::Io,
                    format!("cannot read {}: {error}", dir.display()),
                )
            })?
            .path();
        if path
            .extension()
            .is_some_and(|extension| extension == "toml")
        {
            files.push(path);
        }
    }
    files.sort();
    Ok(files)
}

/// The name of a `revset-aliases` entry in a parsed config file that
/// redefines the `commit_id` function, from the file's root table or from
/// a `--scope` entry at any depth, or `None`. jj resolves a scope nested
/// in a scope, so every level is read, and the name repeats `--scope.`
/// once per level.
pub(crate) fn shadowing_alias_in(table: &toml::Table) -> Option<String> {
    shadowing_alias_under("", table)
}

fn shadowing_alias_under(prefix: &str, table: &toml::Table) -> Option<String> {
    if let Some(name) = table
        .get("revset-aliases")
        .and_then(toml::Value::as_table)
        .into_iter()
        .flat_map(toml::Table::keys)
        .find(|name| shadows_commit_id(name))
    {
        return Some(format!("{prefix}revset-aliases.\"{name}\""));
    }
    table
        .get("--scope")
        .and_then(toml::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(toml::Value::as_table)
        .find_map(|scope| shadowing_alias_under(&format!("{prefix}--scope."), scope))
}

/// Every named commit has exactly one signed rewrite among the commits
/// the run wrote, and nothing else the run wrote carries a signature. A
/// rewrite keeps the change id when the named commit records one, the
/// tree, the author, and the message, and its parents are the named
/// parents with every named commit replaced by its own rewrite, so the
/// match walks from the oldest named commit up. The error names every
/// extra signed commit and every named commit without a rewrite. The shim
/// applies the same match to each payload before the key; this one is the
/// report after the run.
pub(crate) fn signed_exactly(
    named: &[Identity],
    written: &[(Identity, bool)],
) -> Result<(), String> {
    let mut rewrite: BTreeMap<&str, &str> = BTreeMap::new();
    let mut claimed: HashSet<&str> = HashSet::new();
    loop {
        let mut progressed = false;
        for commit in named {
            if rewrite.contains_key(commit.commit_id.as_str()) {
                continue;
            }
            let mut candidates = written.iter().filter(|(candidate, signed)| {
                *signed
                    && !claimed.contains(candidate.commit_id.as_str())
                    && rewrites(commit, candidate, &rewrite)
            });
            if let Some((candidate, _)) = candidates.next()
                && candidates.next().is_none()
            {
                rewrite.insert(&commit.commit_id, &candidate.commit_id);
                claimed.insert(&candidate.commit_id);
                progressed = true;
            }
        }
        if !progressed {
            break;
        }
    }
    let extra: Vec<String> = written
        .iter()
        .filter(|(candidate, signed)| *signed && !claimed.contains(candidate.commit_id.as_str()))
        .map(|(candidate, _)| name_commit(candidate))
        .collect();
    let missing: Vec<String> = named
        .iter()
        .filter(|commit| !rewrite.contains_key(commit.commit_id.as_str()))
        .map(name_commit)
        .collect();
    if extra.is_empty() && missing.is_empty() {
        return Ok(());
    }
    let mut parts = Vec::new();
    if !extra.is_empty() {
        parts.push(format!("jj sign also signed {}", extra.join(", ")));
    }
    if !missing.is_empty() {
        parts.push(format!("no signed rewrite of {}", missing.join(", ")));
    }
    Err(parts.join("; "))
}

/// `candidate` is the rewrite of `named` under the rewrites found so far.
pub(crate) fn rewrites(
    named: &Identity,
    candidate: &Identity,
    rewrite: &BTreeMap<&str, &str>,
) -> bool {
    (named.change_id.is_empty() || named.change_id == candidate.change_id)
        && named.tree_id == candidate.tree_id
        && named.author == candidate.author
        && named.description == candidate.description
        && named.parents.len() == candidate.parents.len()
        && named
            .parents
            .iter()
            .zip(&candidate.parents)
            .all(|(parent, live)| rewrite.get(parent.as_str()).copied().unwrap_or(parent) == live)
}

/// A commit by its ids alone, so the reason carries no repository text.
pub(crate) fn name_commit(commit: &Identity) -> String {
    if commit.change_id.is_empty() {
        return short(&commit.commit_id).to_string();
    }
    format!(
        "{} (change {})",
        short(&commit.commit_id),
        short(&commit.change_id)
    )
}

/// The first `revset-aliases` entry in a listing whose name is a
/// `commit_id(` function alias.
pub(crate) fn shadowing_alias(listing: &str) -> Option<String> {
    listing
        .split('\u{1e}')
        .filter_map(|record| record.trim_matches('\n').split('\u{1f}').next())
        .find(|name| {
            name.strip_prefix("revset-aliases.")
                .is_some_and(shadows_commit_id)
        })
        .map(str::to_string)
}

/// Whether an alias name, with the quoting and whitespace jj allows
/// removed, is a `commit_id(` function alias. A plain `commit_id` symbol
/// does not shadow the function and is left alone.
fn shadows_commit_id(name: &str) -> bool {
    let bare: String = name
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '"' && *c != '\'')
        .collect();
    bare.starts_with("commit_id(")
}

/// The value of `key` among user-scope entries: the one nothing overrides
/// when there is one, otherwise the last one, which a repository entry
/// shadows and which is exactly the value to restore.
pub(crate) fn user_value(listing: &str, key: &str) -> Option<String> {
    let entries: Vec<(&str, &str, &str)> = listing
        .split('\u{1e}')
        .filter_map(|record| {
            let mut fields = record.trim_matches('\n').split('\u{1f}');
            Some((fields.next()?, fields.next()?, fields.next()?))
        })
        .filter(|(name, _, _)| *name == key)
        .collect();
    let (_, value, _) = entries
        .iter()
        .find(|(_, _, overridden)| *overridden == "false")
        .or_else(|| entries.last())?;
    let table: toml::Table = toml::from_str(&format!("v = {value}")).ok()?;
    let value = match table.get("v")? {
        toml::Value::String(text) => text.clone(),
        other => other.to_string(),
    };
    (!value.is_empty()).then_some(value)
}

fn toml_string(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

/// A path jj prints for a workspace: `jj workspace root` or `jj git root`.
fn jj_path(workspace: &Path, args: &[&str]) -> Result<PathBuf, Error> {
    let output = jj(workspace)
        .args(args)
        .output()
        .map_err(|error| Error::new(ErrorKind::Io, format!("cannot run jj: {error}")))?;
    if !output.status.success() {
        return Err(Error::new(
            ErrorKind::Io,
            String::from_utf8_lossy(&output.stderr).trim().to_string(),
        ));
    }
    Ok(canonical(Path::new(
        String::from_utf8_lossy(&output.stdout).trim(),
    )))
}

/// The path with symlinks resolved when it exists, as given otherwise.
fn canonical(path: &Path) -> PathBuf {
    rune::folders::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// jj on the workspace with the git it runs pinned to `git` on PATH: the
/// repository's config can name another program under
/// `git.executable-path`, and every export and import would run it. That
/// git reads the stored objects alone, no replacement and no graft, as the
/// queue's own git does.
fn jj(workspace: &Path) -> Command {
    let mut command = Command::new("jj");
    command
        .arg("-R")
        .arg(workspace)
        .args(["--color=never", "--ignore-working-copy"])
        .args(["--config", "git.executable-path=\"git\""]);
    pin_object_reads(&mut command);
    command
}

/// Whether the pinned transport can authenticate an HTTPS push to `url`:
/// `gh` is logged in for the host, or a trusted (system or user scope)
/// credential helper covers it. SSH and local URLs need none. Checked
/// before the key touch, because a tag that cannot be pushed stays behind
/// as a signed tag no remote has.
pub(crate) fn transport_can_authenticate(url: &str) -> bool {
    if !url.starts_with("https://") && !url.starts_with("http://") {
        return true;
    }
    let host = url
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .split('/')
        .next()
        .unwrap_or("");
    let gh_logged_in = Command::new("gh")
        .args(["auth", "status", "--hostname", host])
        .output()
        .is_ok_and(|output| output.status.success());
    gh_logged_in
        || trusted_credential_helpers()
            .iter()
            .any(|setting| helper_applies(setting, url))
}

/// A `credential[.<url>].helper=<value>` setting with a non-empty value
/// whose scope, when present, is a prefix of `url`.
pub(crate) fn helper_applies(setting: &str, url: &str) -> bool {
    let Some((key, value)) = setting.split_once('=') else {
        return false;
    };
    if value.is_empty() {
        return false;
    }
    match key
        .strip_prefix("credential.")
        .and_then(|rest| rest.strip_suffix(".helper"))
    {
        Some("") | None if key == "credential.helper" => true,
        Some(scope) => url.starts_with(scope.trim_end_matches('/')),
        None => false,
    }
}

/// The credential helpers the system and user scopes name, as `key=value`
/// pairs ready for `-c`. Both the bare `credential.helper` and the
/// URL-scoped `credential.<url>.helper` form count: `gh auth setup-git`
/// writes the latter, and a helper that only exists there would leave an
/// HTTPS push with no credential at all.
fn trusted_credential_helpers() -> Vec<String> {
    let mut helpers = Vec::new();
    for scope in ["--system", "--global"] {
        let output = Command::new("git")
            .args([
                "config",
                scope,
                "--get-regexp",
                r"^credential\.(.+\.)?helper$",
            ])
            .output();
        if let Ok(output) = output
            && output.status.success()
        {
            helpers.extend(helper_settings(&String::from_utf8_lossy(&output.stdout)));
        }
    }
    helpers
}

/// The value the owner's own git config gives `key`: the user scope first,
/// then the system scope. The repository's config is never read.
fn owner_git_setting(key: &str) -> Option<String> {
    ["--global", "--system"].into_iter().find_map(|scope| {
        let output = Command::new("git")
            .args(["config", scope, "--get", key])
            .output()
            .ok()?;
        let value = String::from_utf8_lossy(&output.stdout).trim().to_string();
        (output.status.success() && !value.is_empty()).then_some(value)
    })
}

/// `git config --get-regexp` lines (`key value`, or `key` alone for an
/// empty value) as `key=value` settings for `-c`.
pub(crate) fn helper_settings(listing: &str) -> Vec<String> {
    listing
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(|line| match line.split_once(' ') {
            Some((key, value)) => format!("{key}={value}"),
            None => format!("{line}="),
        })
        .collect()
}

/// Whether jj declined to export this bookmark, which it does for a
/// conflicted one: the head is then whichever side git last saw, and the
/// queue must not sign that.
pub(crate) fn export_refused(stderr: &str, bookmark: &str) -> bool {
    let mut in_failures = false;
    for line in stderr.lines() {
        if line.starts_with("Failed to export some bookmarks") {
            in_failures = true;
            continue;
        }
        if !line.starts_with(' ') {
            in_failures = false;
        }
        if in_failures
            && line
                .split_whitespace()
                .next()
                .map(|name| name.trim_end_matches(':'))
                == Some(bookmark)
        {
            return true;
        }
    }
    false
}

/// The identity of a commit from its git object: tree, author without the
/// timestamp, the message, the parent commit ids (turned into change ids
/// by the caller), and the change id jj stores in the `change-id` header.
pub(crate) fn parse_commit(commit: &str, raw: &str) -> Result<Identity, Error> {
    let (headers, message) = raw.split_once("\n\n").unwrap_or((raw, ""));
    let mut identity = Identity {
        change_id: String::new(),
        commit_id: commit.to_string(),
        tree_id: String::new(),
        author: String::new(),
        description: message.to_string(),
        parents: Vec::new(),
    };
    for line in headers.lines() {
        let Some((name, value)) = line.split_once(' ') else {
            continue;
        };
        match name {
            "tree" => identity.tree_id = value.to_string(),
            "parent" => identity.parents.push(value.to_string()),
            "author" => identity.author = author_without_time(value),
            "change-id" => identity.change_id = value.to_string(),
            _ => {}
        }
    }
    if identity.tree_id.is_empty() || identity.author.is_empty() {
        return Err(Error::new(
            ErrorKind::Parse,
            format!("git returned no commit object for {commit}"),
        ));
    }
    Ok(identity)
}

/// `Name <email> 1789482678 +0200` without the two trailing time fields.
fn author_without_time(value: &str) -> String {
    match value.rfind('>') {
        Some(end) => value[..=end].to_string(),
        None => value.to_string(),
    }
}

pub(crate) fn has_signature(raw: &str) -> bool {
    raw.split_once("\n\n")
        .map_or(raw, |(headers, _)| headers)
        .lines()
        .any(|line| line.starts_with("gpgsig ") || line.starts_with("gpgsig-sha256 "))
}

pub(crate) fn classify_sign_output(success: bool, stderr: &str) -> SignOutcome {
    if success {
        return SignOutcome::Signed;
    }
    let lower = stderr.to_ascii_lowercase();
    if lower.contains("cancel") {
        SignOutcome::Cancelled(stderr.trim().to_string())
    } else if lower.contains("is immutable") {
        SignOutcome::Immutable(stderr.trim().to_string())
    } else if lower.contains("timeout") || lower.contains("timed out") {
        SignOutcome::Timeout(stderr.trim().to_string())
    } else {
        SignOutcome::Failed(stderr.trim().to_string())
    }
}
