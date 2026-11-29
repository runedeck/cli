//! The owner's key as one command each: signing a release tag, signing the
//! head commit again, and verifying a tag or a commit against the
//! repository's `KEYS` file. The signing queue is the `queue` module.
// A facet of the CLI root: the parent owns the module wiring and the
// shared helpers, and each facet uses them freely.
#[allow(clippy::wildcard_imports)]
use super::*;

mod queue;

pub(crate) use queue::state_dir;

use rune::error::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The graft file every git the signer runs reads: the null device, so no
/// `info/grafts` line of the repository is read.
const NO_GRAFTS: &str = "/dev/null";

/// The variable that tells git how many `GIT_CONFIG_KEY_<n>` and
/// `GIT_CONFIG_VALUE_<n>` pairs its environment carries.
const GIT_CONFIG_COUNT: &str = "GIT_CONFIG_COUNT";

/// git with its reads pinned to the stored objects. A `refs/replace`
/// entry would put another commit's content behind an id, and an
/// `info/grafts` line another parent list behind one, for every read that
/// honors them: a range listing would drop a merge parent, and the
/// verification after signing would walk the same cut graph. jj signs the
/// stored commit, and the git it runs for its exports inherits both.
///
/// git prints its graft deprecation hint whenever the graft file opens,
/// and the null device always opens, so the hint is off for every pinned
/// call: one config pair appended after the ones the command, or this
/// process, already passes git through its environment.
pub(crate) fn pin_object_reads(command: &mut Command) -> &mut Command {
    command
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_GRAFT_FILE", NO_GRAFTS);
    if let Some(count) = git_config_count(command) {
        command
            .env(
                format!("GIT_CONFIG_KEY_{count}"),
                "advice.graftFileDeprecated",
            )
            .env(format!("GIT_CONFIG_VALUE_{count}"), "false")
            .env(GIT_CONFIG_COUNT, (count + 1).to_string());
    }
    command
}

/// How many config pairs the git `command` starts already reads from its
/// environment: the count the command sets, else the one this process
/// inherits, and none when neither is set. `None` when the count is not a
/// number, which git refuses on its own.
fn git_config_count(command: &Command) -> Option<usize> {
    let count = match command
        .get_envs()
        .find(|(name, _)| *name == std::ffi::OsStr::new(GIT_CONFIG_COUNT))
    {
        Some((_, Some(value))) => value.to_os_string(),
        Some((_, None)) => return Some(0),
        None => std::env::var_os(GIT_CONFIG_COUNT).unwrap_or_default(),
    };
    if count.is_empty() {
        return Some(0);
    }
    count.to_str()?.parse().ok()
}

/// `rune sign` with a flag and no queue step. The argument parser refuses a
/// call with neither, so the last arm is a guard, never a default action.
pub(crate) fn execute(
    amend: bool,
    tag: Option<&str>,
    commit: Option<&str>,
    verify: Option<&str>,
) -> Result<i32, Error> {
    if let Some(reference) = verify {
        return verify_reference(reference);
    }
    if let Some(name) = tag {
        return queue::tag_now(name, commit);
    }
    if amend {
        return queue::amend_now();
    }
    Err(Error::new(
        ErrorKind::Config,
        "rune sign needs --tag, --verify, --amend, or a queue step: see `rune sign --help`",
    ))
}

pub(crate) fn run_queue(action: super::SignAction, json: bool) -> Result<i32, Error> {
    use super::SignAction;
    match action {
        SignAction::Queue {
            target,
            tag,
            receipt,
            repo,
            prune,
            range,
        } => queue::queue(
            target.as_deref(),
            tag.as_deref(),
            receipt.as_deref(),
            repo.as_deref(),
            prune,
            range,
            json,
        ),
        SignAction::Next => queue::next(json),
        SignAction::All => queue::all(json),
        SignAction::Show {
            bookmark,
            tag,
            id,
            repo,
        } => queue::show(
            &queue::Selector {
                bookmark: bookmark.as_deref(),
                tag: tag.as_deref(),
                id: id.as_deref(),
                repository: repo.as_deref(),
            },
            json,
        ),
        SignAction::Drop {
            bookmark,
            tag,
            id,
            repo,
        } => queue::drop(&queue::Selector {
            bookmark: bookmark.as_deref(),
            tag: tag.as_deref(),
            id: id.as_deref(),
            repository: repo.as_deref(),
        }),
        SignAction::GpgShim { state, args } => queue::gpg_shim(&state, &args),
    }
}

fn verify_reference(reference: &str) -> Result<i32, Error> {
    let allowed = keys_fingerprints(&repository_keys_path()?)?;
    let raw_status = if is_tag(reference) {
        git_raw_verification(&["verify-tag", "--raw", reference])
    } else {
        git_raw_verification(&["verify-commit", "--raw", reference])
    };
    let Some(raw_status) = raw_status? else {
        println!("{reference}: unsigned or invalid signature");
        return Ok(1);
    };
    let Some(fingerprints) = signature_fingerprints(&raw_status) else {
        println!("{reference}: unsigned or invalid signature");
        return Ok(1);
    };
    if fingerprints.iter().any(|print| allowed.contains(print)) {
        println!("{reference}: valid signature from a KEYS key");
        return Ok(0);
    }
    println!(
        "{reference}: foreign signature {}",
        fingerprints.last().map_or("", String::as_str)
    );
    Ok(1)
}

pub(crate) fn branch_push_remote(branch: &str) -> Result<String, Error> {
    for key in [
        format!("branch.{branch}.pushRemote"),
        "remote.pushDefault".to_string(),
        format!("branch.{branch}.remote"),
    ] {
        if let Some(remote) = git_config_value(&key)? {
            return Ok(remote);
        }
    }
    default_push_remote()
}

pub(crate) fn tag_push_remote() -> Result<String, Error> {
    match git_stdout(&["symbolic-ref", "--short", "HEAD"]) {
        Ok(branch) => branch_push_remote(&branch),
        Err(_) => default_push_remote(),
    }
}

fn default_push_remote() -> Result<String, Error> {
    let configured = git_config_value("remote.pushDefault")?;
    let remote_output = git_stdout(&["remote"])?;
    let remotes: Vec<&str> = remote_output.lines().collect();
    select_default_remote(configured.as_deref(), &remotes).ok_or_else(|| {
        Error::new(
            ErrorKind::Config,
            "no default push remote: configure remote.pushDefault or add origin",
        )
    })
}

fn git_config_value(key: &str) -> Result<Option<String>, Error> {
    let output = Command::new("git")
        .args(["config", "--get", key])
        .output()
        .map_err(|error| Error::new(ErrorKind::Io, format!("cannot run git: {error}")))?;
    if output.status.success() {
        return Ok(Some(
            String::from_utf8_lossy(&output.stdout).trim().to_string(),
        ));
    }
    if output.status.code() == Some(1) {
        return Ok(None);
    }
    Err(Error::new(
        ErrorKind::Io,
        format!(
            "git config failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ),
    ))
}

pub(crate) fn select_default_remote(configured: Option<&str>, remotes: &[&str]) -> Option<String> {
    configured
        .map(str::to_string)
        .or_else(|| remotes.contains(&"origin").then(|| "origin".to_string()))
        .or_else(|| (remotes.len() == 1).then(|| remotes[0].to_string()))
}

pub(crate) fn tag_reference(reference: &str) -> String {
    if reference.starts_with("refs/tags/") {
        reference.to_string()
    } else {
        format!("refs/tags/{reference}")
    }
}

fn is_tag(reference: &str) -> bool {
    let mut command = Command::new("git");
    command
        .args(["rev-parse", "--quiet", "--verify"])
        .arg(tag_reference(reference));
    pin_object_reads(&mut command)
        .output()
        .is_ok_and(|output| output.status.success())
}

fn repository_keys_path() -> Result<PathBuf, Error> {
    let top_level = git_stdout(&["rev-parse", "--show-toplevel"])?;
    let path = Path::new(&top_level).join("KEYS");
    if path.exists() {
        Ok(path)
    } else {
        Err(Error::new(
            ErrorKind::Config,
            "no KEYS file at the repository root: verification needs the committed owner keys",
        ))
    }
}

/// Every fingerprint published in `KEYS` at a ref, which is the protected
/// branch as the remote has it: the trust anchor never comes from the
/// working tree a session controls. Refused when the ref has no `KEYS`.
fn keys_fingerprints_at(repo: &queue::repo::Repo, reference: &str) -> Result<Vec<String>, Error> {
    let Some(bytes) = repo.blob(reference, "KEYS")? else {
        return Err(Error::new(
            ErrorKind::Config,
            format!("no KEYS at {reference}: the owner keys are read from the protected branch"),
        ));
    };
    let file = tempfile::NamedTempFile::new()
        .map_err(|error| Error::new(ErrorKind::Io, format!("cannot write KEYS: {error}")))?;
    std::fs::write(file.path(), bytes)
        .map_err(|error| Error::new(ErrorKind::Io, format!("cannot write KEYS: {error}")))?;
    keys_fingerprints(file.path())
        .map_err(|error| Error::new(ErrorKind::Config, format!("KEYS at {reference}: {error}")))
}

/// Every fingerprint `KEYS` pins. The file is `signer FINGERPRINT ADDRESS...`
/// lines (skeleton `sign-with-trusted-keys`): the fingerprint is
/// the pin and the addresses say where a verifier fetches the bytes. The
/// cli needs only the pins, because it verifies with the owner's own gpg
/// keyring, which holds the key. A `KEYS` that is still an armored block
/// (a consumer before the format change) is read through gpg's listing.
fn keys_fingerprints(keys_path: &Path) -> Result<Vec<String>, Error> {
    let content = std::fs::read_to_string(keys_path).map_err(|error| {
        Error::new(
            ErrorKind::Io,
            format!("cannot read {}: {error}", keys_path.display()),
        )
    })?;
    if !content.contains("BEGIN PGP PUBLIC KEY BLOCK") {
        return signer_lines(&content).map_err(|message| {
            Error::new(
                ErrorKind::Config,
                format!("{}: {message}", keys_path.display()),
            )
        });
    }
    keys_fingerprints_from_armor(keys_path)
}

/// The pins of a `signer` KEYS file, upper-cased. A line that is not
/// `signer FINGERPRINT ADDRESS...` is an error, so a typo never widens the
/// trusted set by falling back to "no pins".
pub(crate) fn signer_lines(content: &str) -> Result<Vec<String>, String> {
    let mut pins = Vec::new();
    for (number, raw) in content.lines().enumerate() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let mut fields = line.split_whitespace();
        let keyword = fields.next().unwrap_or("");
        if keyword != "signer" {
            return Err(format!(
                "line {}: a line is `signer <fingerprint> <address>...`, found `{keyword}`",
                number + 1
            ));
        }
        let fingerprint = fields.next().unwrap_or("").to_ascii_uppercase();
        if fingerprint.len() != 40 || !fingerprint.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(format!(
                "line {}: `{fingerprint}` is not a 40-hex fingerprint",
                number + 1
            ));
        }
        if fields.next().is_none() {
            return Err(format!(
                "line {}: {fingerprint} names no address to fetch it from",
                number + 1
            ));
        }
        pins.push(fingerprint);
    }
    if pins.is_empty() {
        return Err("no signer lines".to_string());
    }
    Ok(pins)
}

/// Every fingerprint (primary and subkey) in an armored `KEYS` block, read
/// via gpg's stable colon-delimited listing.
fn keys_fingerprints_from_armor(keys_path: &Path) -> Result<Vec<String>, Error> {
    let output = Command::new("gpg")
        .args(["--show-keys", "--with-colons"])
        .arg(keys_path)
        .output()
        .map_err(|error| Error::new(ErrorKind::Io, format!("cannot run gpg: {error}")))?;
    if !output.status.success() {
        return Err(Error::new(
            ErrorKind::Config,
            format!(
                "gpg cannot read {}: {}",
                keys_path.display(),
                String::from_utf8_lossy(&output.stderr).trim()
            ),
        ));
    }
    Ok(colon_listing_fingerprints(&String::from_utf8_lossy(
        &output.stdout,
    )))
}

pub(crate) fn colon_listing_fingerprints(listing: &str) -> Vec<String> {
    listing
        .lines()
        .filter_map(|line| {
            let mut fields = line.split(':');
            (fields.next() == Some("fpr")).then(|| fields.nth(8))?
        })
        .filter(|fingerprint| !fingerprint.is_empty())
        .map(str::to_string)
        .collect()
}

/// The signing-subkey and primary fingerprints from a complete good signature
/// status, or `None` when gpg reports an invalid, expired, or revoked key.
pub(crate) fn signature_fingerprints(raw_status: &str) -> Option<Vec<String>> {
    let status_words: Vec<&str> = raw_status.lines().filter_map(status_word).collect();
    if status_words
        .iter()
        .any(|word| matches!(*word, "EXPKEYSIG" | "REVKEYSIG" | "ERRSIG"))
        || !status_words.contains(&"GOODSIG")
    {
        return None;
    }
    let valid_signature = raw_status.lines().find(|line| {
        line.strip_prefix("[GNUPG:] ")
            .is_some_and(|status| status.starts_with("VALIDSIG "))
    })?;
    let fields: Vec<&str> = valid_signature.split_whitespace().skip(2).collect();
    let subkey = (*fields.first()?).to_string();
    let primary = (*fields.last()?).to_string();
    if subkey == primary {
        Some(vec![primary])
    } else {
        Some(vec![subkey, primary])
    }
}

fn status_word(line: &str) -> Option<&str> {
    line.strip_prefix("[GNUPG:] ")?.split_whitespace().next()
}

/// git with its reads pinned to the stored objects: a `refs/replace` entry
/// would put another commit's content behind the id the signature is
/// checked on.
fn git_raw_verification(args: &[&str]) -> Result<Option<String>, Error> {
    let mut command = Command::new("git");
    command.args(args);
    let output = pin_object_reads(&mut command)
        .output()
        .map_err(|error| Error::new(ErrorKind::Io, format!("cannot run git: {error}")))?;
    let status_lines = String::from_utf8_lossy(&output.stderr).to_string();
    Ok(verified_status_output(
        output.status.success(),
        &status_lines,
    ))
}

pub(crate) fn verified_status_output(success: bool, raw_status: &str) -> Option<String> {
    success.then(|| raw_status.to_string())
}

/// Environment identity overrides (agent sessions export them) never apply
/// to a signed tag or a commit signed again: the signature is the owner's
/// act, so the objects carry the owner's configured identity.
pub(crate) const IDENTITY_OVERRIDES: [&str; 6] = [
    "GIT_AUTHOR_NAME",
    "GIT_AUTHOR_EMAIL",
    "GIT_AUTHOR_DATE",
    "GIT_COMMITTER_NAME",
    "GIT_COMMITTER_EMAIL",
    "GIT_COMMITTER_DATE",
];

fn git_stdout(args: &[&str]) -> Result<String, Error> {
    let mut command = Command::new("git");
    command.args(args);
    let output = pin_object_reads(&mut command)
        .output()
        .map_err(|error| Error::new(ErrorKind::Io, format!("cannot run git: {error}")))?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
    } else {
        Err(git_stderr_failure(
            args.first().unwrap_or(&""),
            &String::from_utf8_lossy(&output.stderr),
        ))
    }
}

fn git_stderr_failure(operation: &str, stderr: &str) -> Error {
    let cause = stderr.trim();
    let message = if cause.is_empty() {
        format!("git {operation} failed")
    } else {
        format!("git {operation} failed: {cause}")
    };
    Error::new(ErrorKind::Io, message)
}

#[cfg(test)]
mod tests;
