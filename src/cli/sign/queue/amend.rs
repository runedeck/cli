//! `rune sign --amend`: the owner signs the head of the checked-out branch
//! again and replaces its pushed predecessor.
//!
//! A signature is part of the commit object, so signing an existing commit
//! makes a new one. The signer does not run `git commit --amend` in the
//! checkout: that command reads the index, the work tree, the hooks, the
//! filters, and the gpg program of the repository's config, and a session
//! can write every one of them. The signer writes a signed copy of the
//! head through the transport git, checks the copy against `KEYS`, moves
//! the branch onto it, and pushes it under a lease. The tree is the same,
//! so the index and the work tree need no change.

use super::ceremony::{self, shown};
use super::repo::{self, Repo, Signing};
use super::{owner_keys, owner_signature, short, start_path};
use rune::error::{Error, ErrorKind};

pub(crate) fn direct() -> Result<i32, Error> {
    let refused = |reason: String| Error::new(ErrorKind::Config, reason);
    let repo = Repo::open_checkout(&start_path(None)?)?;
    let branch = repo.current_branch()?.ok_or_else(|| {
        refused("HEAD is detached: check out the branch whose head you sign".to_string())
    })?;
    let old = repo
        .rev_parse(&format!("refs/heads/{branch}"))?
        .ok_or_else(|| refused(format!("branch {branch} has no commit")))?;
    let remote = crate::cli::sign::branch_push_remote(&branch)?;
    let url = repo.push_destination(&remote)?.map_err(&refused)?;
    if !repo::transport_can_authenticate(&url) {
        return Err(refused(format!(
            "no credential for {}: log in with `gh auth login` or use an SSH remote",
            shown(&url)
        )));
    }
    let signing = Signing::owner_of(&repo)?;
    let keys = owner_keys(&repo)?;
    // The owner reads the destination before the key is used.
    println!(
        "{} @ {} goes to {remote} {}",
        shown(&branch),
        short(&old),
        shown(&url)
    );

    let mut copy = None;
    let signed = ceremony::retry_at_the_key(&branch, || {
        // The branch still names the commit that the copy is made from.
        if repo.rev_parse(&format!("refs/heads/{branch}"))?.as_deref() != Some(old.as_str()) {
            return Ok(Err(format!("{branch} moved before signing")));
        }
        let (outcome, written) = repo.signed_copy(&old, &signing)?;
        copy = written;
        Ok(Ok(outcome))
    })?;
    if let Err(ceremony::Attempt::NotSigned(reason) | ceremony::Attempt::Failed(reason)) = signed {
        return Err(refused(reason));
    }
    let new = copy.ok_or_else(|| refused("git commit-tree returned no commit".to_string()))?;
    // The copy has no ref on it yet. A signature that does not hold leaves
    // the branch as it was.
    owner_signature(&repo, &new, &signing, &keys)?.map_err(|reason| {
        refused(format!(
            "{reason}: {branch} stays at {}, and nothing was pushed",
            short(&old)
        ))
    })?;
    repo.move_branch(&branch, &new, &old)?;
    let expected = repo.remote_head(&remote, &branch)?;
    repo.push_branch(&url, &branch, &new, expected.as_deref())
        .map_err(|error| {
            refused(format!(
                "{branch} is signed at {} and not pushed: {error}",
                short(&new)
            ))
        })?;
    // The next lease starts from what the remote holds now. A failure here
    // changes nothing that was signed or pushed.
    if let Err(error) = repo.set_remote_head(&remote, &branch, &new) {
        eprintln!("{branch} is pushed, and its remote-tracking ref did not move: {error}");
    }
    println!("re-signed {branch} @ {new}");
    Ok(0)
}
