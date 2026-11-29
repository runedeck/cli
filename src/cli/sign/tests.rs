use super::{
    colon_listing_fingerprints, pin_object_reads, select_default_remote, signature_fingerprints,
    signer_lines, tag_reference, verified_status_output,
};
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

const KEYS_COLON_LISTING: &str = include_str!("fixtures/keys-colons.txt");
const EXPIRED_RAW_STATUS: &str = include_str!("fixtures/verify-raw-expired.txt");
const ERROR_RAW_STATUS: &str = include_str!("fixtures/verify-raw-error.txt");
const REVOKED_RAW_STATUS: &str = include_str!("fixtures/verify-raw-revoked.txt");
const VALID_RAW_STATUS: &str = include_str!("fixtures/verify-raw-valid.txt");
const UNSIGNED_RAW_STATUS: &str = include_str!("fixtures/verify-raw-unsigned.txt");

fn run_git(repository: &Path, arguments: &[&str]) {
    let output = Command::new("git")
        .arg("-C")
        .arg(repository)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .args(arguments)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// git on a scratch repository with a home of its own, so no config of the
/// developer reaches the git under test.
fn scratch_git(scratch: &Path) -> Command {
    let home = scratch.join("home");
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(scratch.join("repo"))
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("GIT_CONFIG_GLOBAL", home.join("gitconfig"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "Model")
        .env("GIT_AUTHOR_EMAIL", "model@example.com")
        .env("GIT_COMMITTER_NAME", "Model")
        .env("GIT_COMMITTER_EMAIL", "model@example.com")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_CONFIG_COUNT");
    command
}

fn git_output(command: &mut Command) -> (String, String) {
    let output = command.output().unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(output.status.success(), "git failed: {stderr}");
    (String::from_utf8_lossy(&output.stdout).into_owned(), stderr)
}

/// A scratch repository of one commit whose `info/grafts` names a parent
/// for it: every git that reads the commit opens the graft file.
fn grafted_repository() -> (TempDir, String) {
    let scratch = TempDir::new().unwrap();
    std::fs::create_dir_all(scratch.path().join("home")).unwrap();
    run_git(scratch.path(), &["init", "--quiet", "--template=", "repo"]);
    let (tree, _) = git_output(scratch_git(scratch.path()).arg("mktree"));
    let (commit, _) =
        git_output(scratch_git(scratch.path()).args(["commit-tree", tree.trim(), "-m", "root"]));
    let commit = commit.trim().to_string();
    let info = scratch.path().join("repo").join(".git").join("info");
    std::fs::create_dir_all(&info).unwrap();
    std::fs::write(
        info.join("grafts"),
        format!("{commit} {}\n", "1".repeat(40)),
    )
    .unwrap();
    (scratch, commit)
}

#[test]
fn pinned_git_writes_no_hint_with_a_grafts_file_present() {
    let (scratch, commit) = grafted_repository();
    let mut command = scratch_git(scratch.path());
    command.args(["rev-list", "--max-count=1", &commit]);

    let (_, stderr) = git_output(pin_object_reads(&mut command));

    assert!(
        !stderr.lines().any(|line| line.starts_with("hint:")),
        "git wrote a hint: {stderr}"
    );
}

#[test]
fn pinned_git_keeps_the_config_pairs_the_caller_passes() {
    let (scratch, _) = grafted_repository();
    let mut command = scratch_git(scratch.path());
    command
        .env("GIT_CONFIG_COUNT", "1")
        .env("GIT_CONFIG_KEY_0", "probe.answer")
        .env("GIT_CONFIG_VALUE_0", "yes")
        .args(["config", "--list"]);

    let (listing, stderr) = git_output(pin_object_reads(&mut command));

    assert!(listing.contains("probe.answer=yes\n"), "{listing}");
    assert!(
        listing.contains("advice.graftfiledeprecated=false\n"),
        "{listing}"
    );
    assert!(!stderr.contains("hint:"), "git wrote a hint: {stderr}");
}

#[test]
fn colon_listing_yields_primary_and_subkey_fingerprints() {
    let fingerprints = colon_listing_fingerprints(KEYS_COLON_LISTING);
    assert_eq!(
        fingerprints,
        vec![
            "29DD2145CE7A818929459B2649F08103D3DA399E".to_string(),
            "786F851F8AE345F5A98B822EC92F47D08BCD9F72".to_string(),
        ]
    );
}

#[test]
fn valid_signature_reports_subkey_then_primary() {
    let fingerprints = signature_fingerprints(VALID_RAW_STATUS).unwrap();
    assert_eq!(
        fingerprints,
        vec![
            "786F851F8AE345F5A98B822EC92F47D08BCD9F72".to_string(),
            "29DD2145CE7A818929459B2649F08103D3DA399E".to_string(),
        ]
    );
}

#[test]
fn signing_directly_with_the_primary_key_reports_one_fingerprint() {
    let raw_status = VALID_RAW_STATUS.replace(
        "VALIDSIG 786F851F8AE345F5A98B822EC92F47D08BCD9F72",
        "VALIDSIG 29DD2145CE7A818929459B2649F08103D3DA399E",
    );
    assert_eq!(
        signature_fingerprints(&raw_status).unwrap(),
        vec!["29DD2145CE7A818929459B2649F08103D3DA399E".to_string()]
    );
}

#[test]
fn unsigned_status_yields_no_fingerprints() {
    assert!(signature_fingerprints(UNSIGNED_RAW_STATUS).is_none());
}

#[test]
fn expired_signature_status_yields_no_fingerprints() {
    assert!(signature_fingerprints(EXPIRED_RAW_STATUS).is_none());
}

#[test]
fn revoked_signature_status_yields_no_fingerprints() {
    assert!(signature_fingerprints(REVOKED_RAW_STATUS).is_none());
}

#[test]
fn error_signature_status_yields_no_fingerprints() {
    assert!(signature_fingerprints(ERROR_RAW_STATUS).is_none());
}

#[test]
fn valid_signature_requires_successful_git_exit_status() {
    assert!(verified_status_output(false, VALID_RAW_STATUS).is_none());
    assert_eq!(
        verified_status_output(true, VALID_RAW_STATUS).as_deref(),
        Some(VALID_RAW_STATUS)
    );
}

#[test]
fn keys_fingerprint_matches_signature_primary() {
    let allowed = colon_listing_fingerprints(KEYS_COLON_LISTING);
    let signature = signature_fingerprints(VALID_RAW_STATUS).unwrap();
    assert!(signature.iter().any(|print| allowed.contains(print)));
}

#[test]
fn detached_tag_uses_origin_as_the_default_remote() {
    assert_eq!(
        select_default_remote(None, &["backup", "origin"]),
        Some("origin".to_string())
    );
}

#[test]
fn configured_default_remote_precedes_origin() {
    assert_eq!(
        select_default_remote(Some("release"), &["origin", "release"]),
        Some("release".to_string())
    );
}

#[test]
fn short_tag_name_resolves_to_a_full_reference() {
    assert_eq!(tag_reference("v1.2.3"), "refs/tags/v1.2.3");
}

#[test]
fn full_tag_reference_remains_unchanged() {
    assert_eq!(tag_reference("refs/tags/v1.2.3"), "refs/tags/v1.2.3");
}

#[test]
fn signer_lines_pin_fingerprints_and_refuse_anything_else() {
    let keys = "# the owner\nsigner 29dd2145ce7a818929459b2649f08103d3da399e git@martinzeman.net N4M3Z@users.noreply.github.com\n\nsigner 786F851F8AE345F5A98B822EC92F47D08BCD9F72 git@martinzeman.net # primary\n";
    assert_eq!(
        signer_lines(keys).unwrap(),
        vec![
            "29DD2145CE7A818929459B2649F08103D3DA399E".to_string(),
            "786F851F8AE345F5A98B822EC92F47D08BCD9F72".to_string(),
        ]
    );
    assert!(
        signer_lines("trusted 29DD2145CE7A818929459B2649F08103D3DA399E a@b\n")
            .unwrap_err()
            .contains("found `trusted`")
    );
    assert!(
        signer_lines("signer ABC a@b\n")
            .unwrap_err()
            .contains("not a 40-hex")
    );
    assert!(
        signer_lines("signer 29DD2145CE7A818929459B2649F08103D3DA399E\n")
            .unwrap_err()
            .contains("no address")
    );
    assert!(
        signer_lines("# only comments\n")
            .unwrap_err()
            .contains("no signer lines")
    );
}
