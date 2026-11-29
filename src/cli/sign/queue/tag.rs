//! The `tag` request: a session names a release tag and the commit it goes
//! on, and the owner signs the tag from the queue. At the key the queue
//! does what `rune sign --tag <TAG> <COMMIT>` does: it creates the signed
//! annotated tag, verifies it against `KEYS`, and pushes that one tag.
//!
//! jj writes no tag objects, so git signs here. The gpg program and the
//! key are the owner's user-scope ones, pinned on the command line as they
//! are for `jj sign`, and no hook of the repository runs.

use super::ceremony::{self, Attempt, shown};
use super::repo::{self, Repo, Signing};
use super::store::{self, Identity, Kind, Request, Status};
use super::{REMOTE, key_in_keys, qualify_receipt, receipt_required, record_request, short};
use rune::error::{Error, ErrorKind};
use std::path::Path;

/// `rune sign queue --tag <TAG> <COMMIT> --receipt <FILE>`: one request to
/// tag the named commit. Nothing is signed and no tag is written.
pub(super) fn queue(
    name: &str,
    revision: Option<&str>,
    receipt: Option<&Path>,
    repository: Option<&Path>,
    json: bool,
) -> Result<i32, Error> {
    let repo = Repo::open(&super::start_path(repository)?)?;
    let revision = revision.ok_or_else(|| {
        Error::new(
            ErrorKind::Config,
            "a tag request names the commit to tag: rune sign queue --tag <TAG> <COMMIT> --receipt <FILE>",
        )
    })?;
    let receipt_path = receipt.ok_or_else(receipt_required)?;
    if !repo.valid_tag_name(name)? {
        return Err(Error::new(
            ErrorKind::Config,
            format!("{} is not a tag name git accepts", shown(name)),
        ));
    }
    if let Some(object) = repo.tag_object(name)? {
        return Err(Error::new(
            ErrorKind::Config,
            format!("tag {name} already exists at {}", short(&object)),
        )
        .with_code("sign.tag_exists"));
    }
    let commit = repo.named_commit(revision)?.ok_or_else(|| {
        Error::new(
            ErrorKind::Config,
            format!(
                "no commit {} in {}: name a commit id or a bookmark",
                shown(revision),
                repo.workspace.display()
            ),
        )
    })?;
    let head = repo.tag_commit(&commit)?.ok_or_else(|| {
        Error::new(
            ErrorKind::Config,
            format!(
                "commit {} is on no bookmark and no remote branch: tag a commit that a branch holds",
                short(&commit)
            ),
        )
    })?;
    let receipt = qualify_receipt(receipt_path, &commit)?;
    let request = Request {
        id: store::new_request_id(&repo.key(), &format!("tag {name}")),
        repository: repo.key(),
        workspace: repo.workspace.to_string_lossy().into_owned(),
        bookmark: String::new(),
        head: head.identity,
        receipt: Some(receipt),
        requested_at: store::now(),
        status: Status::Queued,
        kind: Kind::Tag,
        range: None,
        tag: Some(name.to_string()),
        signed_commit: None,
        claim: None,
        failure: None,
    };
    record_request(&repo, &request, json)
}

/// `next` on a `tag` request. The remote is asked first, so a tag it
/// already has, or a push that cannot authenticate, stops the run before
/// the key. The owner sees the tag, the commit, and the proof, and answers
/// once. Then git signs the tag, the tag is read back and verified, and
/// that one tag is pushed. The signed tag object's id is the result.
pub(super) fn sign(
    repo: &Repo,
    request: &Request,
    signing: &Signing,
    keys: &[String],
    json: bool,
) -> Result<Attempt, Error> {
    let Some(name) = request.tag.as_deref() else {
        return Ok(Attempt::Failed("the request records no tag".to_string()));
    };
    let commit = request.head.commit_id.as_str();
    // The record is a file a session can write. The name and the commit id
    // are checked again, and the view shows the commit as the repository
    // has it now.
    if !repo.valid_tag_name(name)? {
        return Ok(Attempt::Failed(format!(
            "{} is not a tag name git accepts",
            shown(name)
        )));
    }
    if commit.len() != 40 || !commit.chars().all(|c| c.is_ascii_hexdigit()) {
        return Ok(Attempt::Failed(format!(
            "{} is not a full commit id",
            shown(commit)
        )));
    }
    let Some(live) = repo.tag_commit(commit)? else {
        return Ok(Attempt::NotSigned(format!(
            "stale: commit {} is on no bookmark and no remote branch",
            short(commit)
        )));
    };
    // The URL is read once. The owner sees it, and the push takes the same
    // text, so a config that changes while the owner reads moves nothing.
    let url = match repo.push_destination(REMOTE)? {
        Ok(url) => url,
        Err(reason) => return Ok(Attempt::NotSigned(reason)),
    };
    if let Err(reason) = remote_takes(repo, name, REMOTE, &url) {
        return Ok(Attempt::NotSigned(reason));
    }
    ceremony::show(json, &view(request, name, &live.identity, &url));
    if !ceremony::acknowledge(&format!("sign tag {} on {}?", shown(name), short(commit)))? {
        return Ok(Attempt::NotSigned("declined".to_string()));
    }
    create_verify_push(repo, name, commit, &url, signing, keys, || {
        still_wanted(repo, name, commit)
    })
}

/// `rune sign --tag <TAG> [COMMIT]`: the owner signs a tag now, with no
/// request and no prompt. It is the queue's own path from the remote check
/// on: the same destination, the same signing, the same check against
/// `KEYS`, and the same push of the verified object. The repository's git
/// config has no part in any of them.
pub(crate) fn direct(name: &str, revision: Option<&str>) -> Result<i32, Error> {
    let refused = |reason: String| Error::new(ErrorKind::Config, reason);
    let repo = Repo::open_checkout(&super::start_path(None)?)?;
    if !repo.valid_tag_name(name)? {
        return Err(refused(format!(
            "{} is not a tag name git accepts",
            shown(name)
        )));
    }
    if let Some(object) = repo.tag_object(name)? {
        return Err(
            refused(format!("tag {name} already exists at {}", short(&object)))
                .with_code("sign.tag_exists"),
        );
    }
    // A commit id or a bookmark, as the queue takes it, or else a revision
    // of this checkout such as `HEAD`, which is the default.
    let revision = revision.unwrap_or("HEAD");
    let commit = match repo.named_commit(revision)? {
        Some(commit) => Some(commit),
        None => repo.checkout_commit(revision)?,
    }
    .ok_or_else(|| {
        refused(format!(
            "no commit {} in {}",
            shown(revision),
            repo.workspace.display()
        ))
    })?;
    let remote = crate::cli::sign::tag_push_remote()?;
    let url = repo.push_destination(&remote)?.map_err(&refused)?;
    remote_takes(&repo, name, &remote, &url).map_err(&refused)?;
    let signing = Signing::owner_of(&repo)?;
    let keys = super::owner_keys(&repo)?;
    println!(
        "tag {} on {} goes to {remote} {}",
        shown(name),
        short(&commit),
        shown(&url)
    );
    let attempt = create_verify_push(&repo, name, &commit, &url, &signing, &keys, || {
        Ok(match repo.tag_object(name)? {
            Some(object) => Err(format!("tag {name} exists at {}", short(&object))),
            None => Ok(()),
        })
    })?;
    match attempt {
        Attempt::Signed(_) => {
            println!("signed tag {name} pushed to {remote}");
            Ok(0)
        }
        Attempt::NotSigned(reason) | Attempt::Failed(reason) => Err(refused(reason)),
    }
}

/// What the queue and `rune sign --tag` share once the owner agreed: sign
/// the annotated tag at the key, read it back, verify it against `KEYS`,
/// and push the verified object to `url`. `still_holds` runs before every
/// attempt at the key, and its refusal stops the run with nothing signed.
fn create_verify_push(
    repo: &Repo,
    name: &str,
    commit: &str,
    url: &str,
    signing: &Signing,
    keys: &[String],
    mut still_holds: impl FnMut() -> Result<Result<(), String>, Error>,
) -> Result<Attempt, Error> {
    let label = format!("tag {name}");
    let signed = ceremony::retry_at_the_key(&label, || {
        if let Err(reason) = still_holds()? {
            return Ok(Err(reason));
        }
        repo.sign_tag(name, commit, signing).map(Ok)
    })?;
    if let Err(attempt) = signed {
        return Ok(attempt);
    }
    let object = match read_back(repo, name, commit, signing, keys)? {
        Ok(object) => object,
        Err(reason) => return Ok(Attempt::Failed(reason)),
    };
    // The verified object, by its id: the ref is the session's to move.
    if let Err(error) = repo.push_tag(url, name, &object) {
        return Ok(Attempt::Failed(format!(
            "tag {name} is signed at {} and not pushed: {error}. Push it with `git push {} {object}:refs/tags/{name}`",
            short(&object),
            shown(url)
        )));
    }
    // jj reads the new tag at its next import in any case, so a failure
    // here changes nothing that was signed or pushed.
    if let Err(error) = repo.import() {
        eprintln!("tag {name} is pushed, and jj did not import it: {error}");
    }
    Ok(Attempt::Signed(object))
}

/// The repository at `url` can take the tag: the push has a credential for
/// it, and it has no tag of that name. A remote that does not answer is a
/// refusal too, because the push after the key would fail.
fn remote_takes(repo: &Repo, name: &str, remote: &str, url: &str) -> Result<(), String> {
    if !repo::transport_can_authenticate(url) {
        return Err(format!(
            "no credential for {}: the push runs `gh auth git-credential` and the system and user credential helpers, never a repository-scope one. Log in with `gh auth login` or use an SSH remote",
            shown(url)
        ));
    }
    match repo.remote_tag(url, name) {
        Ok(None) => Ok(()),
        Ok(Some(object)) => Err(format!(
            "stale: {remote} already has tag {name} at {}",
            short(&object)
        )),
        Err(reason) => Err(format!("cannot read the tags of {remote}: {reason}")),
    }
}

/// The request still holds right before the key: no tag of that name
/// exists, and a branch still holds the commit.
fn still_wanted(repo: &Repo, name: &str, commit: &str) -> Result<Result<(), String>, Error> {
    if let Some(object) = repo.tag_object(name)? {
        return Ok(Err(format!(
            "stale: tag {name} exists at {}",
            short(&object)
        )));
    }
    if repo.tag_commit(commit)?.is_none() {
        return Ok(Err(format!(
            "stale: commit {} is on no bookmark and no remote branch",
            short(commit)
        )));
    }
    Ok(Ok(()))
}

/// After the run: the tag is an annotated tag on the recorded commit, and
/// its signature is from a key in `KEYS`. A tag that fails either check is
/// removed, so nothing unverified stays behind for a later push.
fn read_back(
    repo: &Repo,
    name: &str,
    commit: &str,
    signing: &Signing,
    keys: &[String],
) -> Result<Result<String, String>, Error> {
    let Some(object) = repo.tag_object(name)? else {
        return Ok(Err("git tag returned without a tag".to_string()));
    };
    let Err(reason) = holds(repo, &object, commit, signing, keys)? else {
        return Ok(Ok(object));
    };
    Ok(Err(match repo.delete_tag(name, &object) {
        Ok(()) => format!("{reason}. The tag was removed"),
        Err(error) => format!("{reason}. The tag could not be removed: {error}"),
    }))
}

fn holds(
    repo: &Repo,
    object: &str,
    commit: &str,
    signing: &Signing,
    keys: &[String],
) -> Result<Result<(), String>, Error> {
    if !repo.is_tag_object(object)? {
        return Ok(Err(format!("{} is not an annotated tag", short(object))));
    }
    if repo.rev_parse(object)?.as_deref() != Some(commit) {
        return Ok(Err(format!(
            "tag object {} does not name commit {}",
            short(object),
            short(commit)
        )));
    }
    Ok(key_in_keys(repo.verify_tag(object, signing)?, keys))
}

/// What the owner sees before the key signs a tag: the tag, the commit
/// with its author and subject as the repository has them, the remote and
/// the URL that the tag is pushed to, and the proof.
fn view(request: &Request, name: &str, commit: &Identity, url: &str) -> String {
    let mut lines = vec![
        format!("tag          {}", shown(name)),
        format!("commit       {}", commit.commit_id),
        format!(
            "             {}  {}",
            shown(&commit.author),
            shown(commit.description.lines().next().unwrap_or(""))
        ),
        format!("workspace    {}", shown(&request.workspace)),
        format!("push to      {REMOTE} {}", shown(url)),
    ];
    lines.extend(ceremony::receipt_lines(request));
    let mut out = lines.join("\n");
    out.push('\n');
    out
}
