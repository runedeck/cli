//! What every run at the key shares: the retry rule, the view the owner
//! reads, and the one acknowledgment the owner gives before the key.

use super::repo::{Repo, SignOutcome, Signing};
use super::store::{Identity, RangeRequest, Request};
use super::{SIGN_ATTEMPTS, short};
use crate::cli::hook::run::visible;
use rune::error::{Error, ErrorKind};
use std::io::{BufRead, IsTerminal, Write};

/// Repository text as the view prints it: a commit message, an author, a
/// bookmark, a tag, a path. A control character, a terminal escape, or a
/// Unicode format character shows as `\xNN` or `\u{NNNN}`, so a subject
/// cannot erase or reorder a line the owner is about to sign over. The
/// text is printed on one line, so a newline shows too.
pub(crate) fn shown(text: &str) -> String {
    visible(text, false)
}

/// The terminal the acknowledgment is read from. Tests point it at a file.
const TTY_VARIABLE: &str = "RUNE_SIGN_TTY";

/// What one run at the key produced for a request.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Attempt {
    /// The signed commit id, or for a tag request the id of the signed tag
    /// object. The request is recorded as signed.
    Signed(String),
    /// Nothing was signed: a refusal, a cancellation, or a moved head. The
    /// request stays current for the next run.
    NotSigned(String),
    /// The key touched but the result does not hold; the request is
    /// recorded as failed and never signed over.
    Failed(String),
}

/// The pinentry waits for the PIN and the card touch for a few seconds
/// only (the PIN cache is short by design). A touch while another window
/// has focus types a one-time password there instead.
pub(crate) const TIMEOUT_HINT: &str = "Keep the pinentry focused and touch the key as soon as it appears; a touch while another window has focus types an OTP into that window.";

/// The protected branch still points at the recorded base. A fetch while
/// the owner reads the view, or between two attempts at the key, moves it,
/// and the range would be signed above a base the owner never saw.
pub(crate) fn base_holds(repo: &Repo, range: &RangeRequest) -> Result<Result<(), String>, Error> {
    let now = repo.rev_parse(&range.protected)?;
    if now.as_deref() == Some(range.base.as_str()) {
        return Ok(Ok(()));
    }
    Ok(Err(format!(
        "stale: {} moved to {} since the request: rebase and queue again",
        range.protected,
        now.as_deref().map_or("nothing", short)
    )))
}

/// Before every attempt the bookmark must still point at the commit
/// observed under the lock, and a range's protected branch at its base: a
/// head or a base that moved after the claim is stale and nothing is
/// signed. Every refusal leaves the request current, except a run that
/// asked the key for a commit outside the named set: the shim refused it
/// before the key, and the request fails, because something redirected
/// the run and the owner must look before anything is signed again.
pub(crate) fn sign_with_retry(
    repo: &Repo,
    bookmark: &str,
    observed: &str,
    commits: &[String],
    range: Option<&RangeRequest>,
    signing: &Signing,
) -> Result<Result<(), Attempt>, Error> {
    retry_at_the_key(bookmark, || {
        let Some(head) = repo.head(bookmark)? else {
            return Ok(Err(format!("bookmark {bookmark} vanished")));
        };
        if head.identity.commit_id != observed {
            return Ok(Err(format!(
                "stale: {bookmark} moved to {} before signing",
                short(&head.identity.commit_id)
            )));
        }
        if let Some(range) = range
            && let Err(reason) = base_holds(repo, range)?
        {
            return Ok(Err(reason));
        }
        repo.sign(commits, signing).map(Ok)
    })
}

/// The retry rule of every run at the key: at most three attempts, and a
/// second attempt only after a reported timeout. `attempt` checks what
/// must still hold and then asks the key once. Its refusal text, a
/// cancellation, and any other failure leave the request current. A
/// payload the signing program refused fails the request.
pub(crate) fn retry_at_the_key(
    subject: &str,
    mut attempt: impl FnMut() -> Result<Result<SignOutcome, String>, Error>,
) -> Result<Result<(), Attempt>, Error> {
    let not_signed = |reason: String| Ok(Err(Attempt::NotSigned(reason)));
    for count in 1..=SIGN_ATTEMPTS {
        let outcome = match attempt()? {
            Ok(outcome) => outcome,
            Err(reason) => return not_signed(reason),
        };
        match outcome {
            SignOutcome::Signed => return Ok(Ok(())),
            SignOutcome::Timeout(detail) if count < SIGN_ATTEMPTS => {
                eprintln!("signing timed out (attempt {count} of {SIGN_ATTEMPTS}): {detail}");
                eprintln!("{TIMEOUT_HINT}");
            }
            SignOutcome::Timeout(detail) => {
                return not_signed(format!("timed out: {detail}. {TIMEOUT_HINT}"));
            }
            SignOutcome::Cancelled(detail) => return not_signed(format!("cancelled: {detail}")),
            SignOutcome::Immutable(detail) => {
                return not_signed(format!(
                    "refused: {subject} is immutable, which for a pushed bookmark means the head is published. Sign before you push. {detail}"
                ));
            }
            SignOutcome::Refused(detail) => return Ok(Err(Attempt::Failed(detail))),
            SignOutcome::Failed(detail) => return not_signed(format!("failed: {detail}")),
        }
    }
    not_signed("timed out".to_string())
}

/// What the owner sees before the key signs a range: the bookmark, the
/// workspace, every commit the push adds with its author, and the proof.
pub(crate) fn range_view(request: &Request, range: &RangeRequest, commits: &[Identity]) -> String {
    let mut lines: Vec<String> = Vec::new();
    lines.push(format!("bookmark     {}", shown(&request.bookmark)));
    lines.push(format!("workspace    {}", shown(&request.workspace)));
    lines.extend(range_lines(range, commits));
    lines.extend(receipt_lines(request));
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

/// The proof lines of a view: the receipt the session named, the queue's
/// copy of it, and its exit line.
pub(crate) fn receipt_lines(request: &Request) -> Vec<String> {
    let Some(receipt) = &request.receipt else {
        return Vec::new();
    };
    let mut lines = vec![format!("proof        {}", shown(&receipt.path))];
    // The queue's own copy, which the signer reads when the session's
    // file is gone.
    if let Some(copy) = &receipt.copy {
        lines.push(format!("kept         {}", shown(copy)));
    }
    lines.push(format!("exit         {}", shown(&receipt.exit_line)));
    lines
}

/// The range, its size, one line per author with that author's count, and
/// one line per commit, oldest first. Authors and subjects are shown with
/// their control and format characters visible.
pub(crate) fn range_lines(range: &RangeRequest, commits: &[Identity]) -> Vec<String> {
    let mut lines = Vec::new();
    let head = commits
        .last()
        .map_or(range.base.as_str(), |commit| commit.commit_id.as_str());
    lines.push(format!(
        "range        {} at {}..{}",
        shown(&range.protected),
        short(&range.base),
        short(head)
    ));
    lines.push(format!("commits      {}", commits.len()));
    let mut authors: Vec<(&str, usize)> = Vec::new();
    for commit in commits {
        match authors
            .iter_mut()
            .find(|(author, _)| *author == commit.author)
        {
            Some((_, count)) => *count += 1,
            None => authors.push((commit.author.as_str(), 1)),
        }
    }
    authors.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
    for (author, count) in authors {
        lines.push(format!("author       {} {count}", shown(author)));
    }
    for commit in commits {
        lines.push(format!(
            "             {}  {}  {}",
            short(&commit.commit_id),
            shown(&commit.author),
            shown(commit.description.lines().next().unwrap_or(""))
        ));
    }
    lines
}

/// The view the owner acknowledges: on stdout in text mode, where the
/// outcome lines follow it, and on stderr under `--json`, so stdout holds
/// the JSON document alone.
pub(crate) fn show(json: bool, view: &str) {
    if json {
        eprint!("{view}");
    } else {
        print!("{view}");
    }
}

/// One `y` on the terminal, and nothing else, is the owner's acknowledgment.
pub(crate) fn acknowledge(prompt: &str) -> Result<bool, Error> {
    let path = std::env::var_os(TTY_VARIABLE)
        .filter(|value| !value.is_empty())
        .map_or_else(
            || std::path::PathBuf::from("/dev/tty"),
            std::path::PathBuf::from,
        );
    let reader = std::fs::File::open(&path).map_err(|error| {
        Error::new(
            ErrorKind::Config,
            format!(
                "cannot open {} for the acknowledgment: {error}",
                path.display()
            ),
        )
    })?;
    // The prompt goes to the terminal itself when the answer comes from
    // one, and to stderr when the answer comes from a file, so the file
    // is never overwritten before it is read.
    if reader.is_terminal() {
        if let Ok(mut terminal) = std::fs::OpenOptions::new().write(true).open(&path) {
            let _ = write!(terminal, "{prompt} [y/N] ");
            let _ = terminal.flush();
        }
    } else {
        eprint!("{prompt} [y/N] ");
    }
    let mut answer = String::new();
    std::io::BufReader::new(reader)
        .read_line(&mut answer)
        .map_err(|error| {
            Error::new(
                ErrorKind::Io,
                format!("cannot read the acknowledgment: {error}"),
            )
        })?;
    Ok(matches!(answer.trim(), "y" | "Y"))
}
