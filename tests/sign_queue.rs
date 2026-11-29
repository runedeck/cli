//! The signing queue against a real jj repository with a throwaway gpg key.
//! Skips when jj or gpg is missing, the way the init tests skip without jj.

mod support;
use assert_cmd::Command;
use predicates::prelude::*;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command as Process;
use tempfile::TempDir;

struct Fixture {
    _home: TempDir,
    /// `HOME` for every process the test runs: nothing reads the owner's.
    home: PathBuf,
    /// The one git config file every process reads, as `GIT_CONFIG_GLOBAL`.
    git_config: PathBuf,
    state: PathBuf,
    workspace: PathBuf,
    gnupg: PathBuf,
    xdg_config: PathBuf,
    /// A file whose content makes the fake gpg fail once with that message.
    fail_once: PathBuf,
    /// A shell script the fake gpg runs once, before it signs, and removes.
    before_sign: PathBuf,
}

/// The owner's fingerprint from the repository's own KEYS file, which the
/// fake gpg reports in its VALIDSIG line so the KEYS check passes.
const OWNER_FINGERPRINT: &str = "29DD2145CE7A818929459B2649F08103D3DA399E";

/// jj signs with `gpg -abu <key>` over stdin; git verifies with
/// `--status-fd=1 --verify <sig> -` and reads the GOODSIG and VALIDSIG
/// status lines. This program honors both contracts without a gpg-agent,
/// which the test sandbox cannot start. It fails once on request to
/// exercise the retry rule. With `FAKE_GPG_WAIT` set to a directory holding
/// an `armed` file, one signing call blocks until `go` appears there and
/// then times out, so a test can act while the owner's card is "busy"; the
/// retry that follows signs. With `FAKE_GPG_BEFORE_SIGN` naming a script,
/// one signing call runs it first and removes it, so a test can move a ref
/// while the owner is at the key. On `--show-keys` it lists the owner
/// fingerprint. git signs a tag with `--status-fd=2 -bsau <key>` and needs
/// the `SIG_CREATED` status line: that call honors the fail-once file too,
/// and with `FAKE_GPG_TAG_LOG` set it appends the payload and the key it was
/// given to that file. With `FAKE_GPG_AFTER_VERIFY` naming a script, one
/// verification call runs it and removes it, so a test can move a ref
/// between the check of a signature and the step that follows.
const FAKE_GPG: &str = r#"#!/bin/sh
case " $* " in
  *" --show-keys "*)
    printf 'fpr:::::::::%s:\n' "${FAKE_GPG_KEY:-29DD2145CE7A818929459B2649F08103D3DA399E}"
    ;;
  *" -bsau "*)
    if [ -s "$FAKE_GPG_FAIL_ONCE" ]; then
      message=$(cat "$FAKE_GPG_FAIL_ONCE"); : > "$FAKE_GPG_FAIL_ONCE"
      echo "gpg: signing failed: $message" >&2; exit 2
    fi
    if [ -n "$FAKE_GPG_TAG_LOG" ]; then
      cat >> "$FAKE_GPG_TAG_LOG"; printf '=====\nargs: %s\n' "$*" >> "$FAKE_GPG_TAG_LOG"
    else
      cat >/dev/null
    fi
    key="${FAKE_GPG_KEY:-29DD2145CE7A818929459B2649F08103D3DA399E}"
    printf '[GNUPG:] BEGIN_SIGNING H10\n[GNUPG:] SIG_CREATED D 22 10 00 1789482678 %s\n' "$key" >&2
    printf -- '-----BEGIN PGP SIGNATURE-----\nfake %s\n-----END PGP SIGNATURE-----\n' "$key"
    ;;
  *" -abu "*)
    if [ -n "$FAKE_GPG_BEFORE_SIGN" ] && [ -e "$FAKE_GPG_BEFORE_SIGN" ]; then
      hook="$FAKE_GPG_BEFORE_SIGN"; sh "$hook"; rm -f "$hook"
    fi
    if [ -n "$FAKE_GPG_WAIT" ] && [ -e "$FAKE_GPG_WAIT/armed" ]; then
      rm -f "$FAKE_GPG_WAIT/armed"
      : > "$FAKE_GPG_WAIT/in-sign"
      tries=0
      while [ ! -e "$FAKE_GPG_WAIT/go" ] && [ "$tries" -lt 300 ]; do sleep 0.1; tries=$((tries + 1)); done
      rm -f "$FAKE_GPG_WAIT/go"
      echo "gpg: signing failed: Timeout" >&2; exit 2
    fi
    if [ -s "$FAKE_GPG_FAIL_ONCE" ]; then
      message=$(cat "$FAKE_GPG_FAIL_ONCE"); : > "$FAKE_GPG_FAIL_ONCE"
      echo "gpg: signing failed: $message" >&2; exit 2
    fi
    if [ -n "$FAKE_GPG_LOG" ]; then
      cat >> "$FAKE_GPG_LOG"; printf '=====\n' >> "$FAKE_GPG_LOG"
    else
      cat >/dev/null
    fi
    printf -- '-----BEGIN PGP SIGNATURE-----\nfake %s\n-----END PGP SIGNATURE-----\n' "${FAKE_GPG_KEY:-29DD2145CE7A818929459B2649F08103D3DA399E}"
    ;;
  *" --verify "*)
    cat >/dev/null
    if [ -n "$FAKE_GPG_AFTER_VERIFY" ] && [ -e "$FAKE_GPG_AFTER_VERIFY" ]; then
      hook="$FAKE_GPG_AFTER_VERIFY"; sh "$hook"; rm -f "$hook"
    fi
    key="${FAKE_GPG_KEY:-29DD2145CE7A818929459B2649F08103D3DA399E}"
    printf '[GNUPG:] NEWSIG\n[GNUPG:] GOODSIG %s Owner Test <owner@example.com>\n[GNUPG:] VALIDSIG %s 2026-09-15 1789482678 0 4 0 1 10 00 %s\n' "$key" "$key" "$key"
    ;;
  *) exit 3 ;;
esac
"#;

fn tool_present(name: &str) -> bool {
    Process::new(name)
        .arg("--version")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok()
}

fn run(command: &mut Process) -> String {
    let output = command.output().expect("command runs");
    assert!(
        output.status.success(),
        "{:?} failed:\n{}",
        command,
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

fn jj(fixture: &Fixture) -> Process {
    let mut command = Process::new("jj");
    command
        .arg("-R")
        .arg(&fixture.workspace)
        .env("JJ_USER", "Model One")
        .env("JJ_EMAIL", "model-one@example.com")
        .env("JJ_CONFIG", fixture.workspace.join(".jjconfig.toml"))
        .env("FAKE_GPG_FAIL_ONCE", &fixture.fail_once)
        .env("FAKE_GPG_BEFORE_SIGN", &fixture.before_sign);
    isolate(&mut command, fixture);
    command
}

/// Every process the test runs reads the scratch home, git config, gpg
/// home, and XDG config, never the owner's.
fn isolate(command: &mut Process, fixture: &Fixture) {
    command
        .env("HOME", &fixture.home)
        .env("GIT_CONFIG_GLOBAL", &fixture.git_config)
        .env("GNUPGHOME", &fixture.gnupg)
        .env("XDG_CONFIG_HOME", &fixture.xdg_config);
}

/// A colocated jj repository signed through the fake gpg, with the
/// repository's real KEYS file so the owner-key check runs against gpg.
fn fixture() -> Option<Fixture> {
    if !tool_present("jj") || !tool_present("gpg") {
        return None;
    }
    let home = TempDir::new().expect("tempdir");
    let fake_gpg = home.path().join("fake-gpg");
    fs::write(&fake_gpg, FAKE_GPG).expect("fake gpg");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&fake_gpg, fs::Permissions::from_mode(0o755)).expect("chmod");
    }
    let workspace = home.path().join("repo");
    run(Process::new("jj")
        .args(["git", "init", "--colocate"])
        .arg(&workspace));
    fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("KEYS"),
        workspace.join("KEYS"),
    )
    .expect("KEYS");
    // `main@origin` would make the base immutable to jj, and the tests sign
    // it in place; the fixture has no immutable commits.
    fs::write(
        workspace.join(".jjconfig.toml"),
        format!(
            "[signing]\nbackend = \"gpg\"\nkey = \"{OWNER_FINGERPRINT}\"\n[signing.backends.gpg]\nprogram = \"{}\"\n[revset-aliases]\n\"immutable_heads()\" = \"none()\"\n",
            fake_gpg.display()
        ),
    )
    .expect("jj config");
    // The real gpg reads KEYS from an empty home, so the user's keyring
    // and its locks stay untouched.
    let gnupg = home.path().join("gnupg");
    fs::create_dir_all(&gnupg).expect("gnupg home");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&gnupg, fs::Permissions::from_mode(0o700)).expect("chmod");
    }
    let xdg_config = home.path().join("xdg-config");
    fs::create_dir_all(&xdg_config).expect("xdg config");
    let scratch_home = home.path().join("home");
    fs::create_dir_all(&scratch_home).expect("home");
    let git_config = scratch_home.join("gitconfig");
    fs::write(
        &git_config,
        "[user]\n\tname = Owner Test\n\temail = owner@example.com\n",
    )
    .expect("git config");
    let fixture = Fixture {
        state: home.path().join("state"),
        fail_once: home.path().join("fail-once"),
        before_sign: home.path().join("before-sign.sh"),
        home: scratch_home,
        git_config,
        gnupg,
        xdg_config,
        _home: home,
        workspace,
    };
    fs::write(&fixture.fail_once, "").expect("flag file");
    run(jj(&fixture).args(["describe", "-m", "feat: base"]));
    run(jj(&fixture).args(["bookmark", "set", "change/base", "-r", "@"]));
    run(jj(&fixture).args(["new", "-m", "feat: top"]));
    fs::write(fixture.workspace.join("top.txt"), "top\n").expect("file");
    run(jj(&fixture).args(["bookmark", "set", "change/top", "-r", "@"]));
    run(jj(&fixture).args(["new"]));
    // The protected branch as origin has it, where KEYS is read from: the
    // base commit carries the repository's KEYS file.
    let base = head_commit(&fixture, "change/base");
    set_remote_ref(&fixture, "main", &base);
    Some(fixture)
}

/// Point `refs/remotes/origin/<name>` at a commit, as a fetch would.
fn set_remote_ref(fixture: &Fixture, name: &str, commit: &str) {
    run(git(fixture).args(["update-ref", &format!("refs/remotes/origin/{name}"), commit]));
}

fn git(fixture: &Fixture) -> Process {
    let mut command = Process::new("git");
    command.arg("-C").arg(&fixture.workspace);
    isolate(&mut command, fixture);
    command
}

fn head_commit(fixture: &Fixture, bookmark: &str) -> String {
    run(jj(fixture).args([
        "log",
        "--no-graph",
        "-r",
        &format!("bookmarks(exact:\"{bookmark}\")"),
        "-T",
        "commit_id",
    ]))
}

fn head_is_signed(fixture: &Fixture, bookmark: &str) -> bool {
    run(jj(fixture).args([
        "log",
        "--no-graph",
        "-r",
        &format!("bookmarks(exact:\"{bookmark}\")"),
        "-T",
        "if(signature, \"signed\", \"unsigned\")",
    ])) == "signed"
}

fn receipt(fixture: &Fixture, name: &str, commit: &str, exit: &str) -> PathBuf {
    let path = fixture.workspace.join(name);
    fs::write(
        &path,
        format!("bookmark: x [move sideways from 0000 to {commit}]\n{exit}\n"),
    )
    .expect("receipt");
    path
}

fn rune(fixture: &Fixture) -> Command {
    Command::from_std(rune_process(fixture))
}

/// The binary as a plain process, for a signer that must run in the
/// background while the test acts.
fn rune_process(fixture: &Fixture) -> Process {
    let mut command = support::rune_process();
    configure(&mut command, fixture);
    command
}

fn configure(command: &mut Process, fixture: &Fixture) {
    command
        .env("RUNE_STATE_DIR", &fixture.state)
        .env("RUNE_NO_NOTIFY", "1")
        .env("JJ_CONFIG", fixture.workspace.join(".jjconfig.toml"))
        .env("FAKE_GPG_FAIL_ONCE", &fixture.fail_once)
        .env("FAKE_GPG_BEFORE_SIGN", &fixture.before_sign)
        .current_dir(&fixture.workspace);
    isolate(command, fixture);
}

#[test]
#[cfg_attr(
    windows,
    ignore = "signs through a fake gpg, a shell script that jj must start as its signing program"
)]
fn stacked_requests_sign_base_first_and_the_descendant_stays_current() {
    let Some(fixture) = fixture() else {
        eprintln!("skipped: jj or gpg is not installed");
        return;
    };
    let base = head_commit(&fixture, "change/base");
    let top = head_commit(&fixture, "change/top");
    let base_receipt = receipt(&fixture, "base.log", &base, "dryrun-exit=0");
    let top_receipt = receipt(&fixture, "top.log", &top, "exit=0");

    // The descendant is queued first on purpose: order must come from ancestry.
    rune(&fixture)
        .args(["sign", "queue", "change/top", "--receipt"])
        .arg(&top_receipt)
        .assert()
        .success()
        .stdout(predicate::str::contains("rune sign next"));
    rune(&fixture)
        .args(["sign", "queue", "change/base", "--receipt"])
        .arg(&base_receipt)
        .assert()
        .success();

    let listing = rune(&fixture)
        .args(["sign", "queue"])
        .output()
        .expect("list")
        .stdout;
    let listing = String::from_utf8_lossy(&listing);
    let base_line = listing
        .lines()
        .position(|line| line.contains("change/base"))
        .expect("base is listed");
    let top_line = listing
        .lines()
        .position(|line| line.contains("change/top"))
        .expect("top is listed");
    assert!(base_line < top_line, "base must list first:\n{listing}");
    assert!(
        listing
            .lines()
            .any(|line| line.starts_with("blocked") && line.contains("change/top")),
        "top is blocked behind base:\n{listing}"
    );

    rune(&fixture)
        .args(["sign", "next"])
        .assert()
        .success()
        .stdout(predicate::str::contains("signed change/base"));
    assert!(head_is_signed(&fixture, "change/base"));
    assert!(!head_is_signed(&fixture, "change/top"));

    // Signing the base rewrote the top; the request must still be current.
    let listing = rune(&fixture)
        .args(["sign", "queue"])
        .output()
        .expect("list")
        .stdout;
    let listing = String::from_utf8_lossy(&listing);
    assert!(
        listing
            .lines()
            .any(|line| line.starts_with("current") && line.contains("change/top")),
        "top stays current after its base is signed:\n{listing}"
    );

    rune(&fixture)
        .args(["sign", "all"])
        .assert()
        .success()
        .stdout(predicate::str::contains("signed change/top"));
    assert!(head_is_signed(&fixture, "change/top"));

    rune(&fixture)
        .args(["sign", "queue", "--prune"])
        .assert()
        .success()
        .stdout(predicate::str::contains("pruned").count(2));
}

#[test]
#[cfg_attr(
    windows,
    ignore = "signs through a fake gpg, a shell script that jj must start as its signing program"
)]
fn a_request_refuses_a_failing_receipt_a_foreign_receipt_and_a_signed_head() {
    let Some(fixture) = fixture() else {
        eprintln!("skipped: jj or gpg is not installed");
        return;
    };
    let base = head_commit(&fixture, "change/base");
    let failing = receipt(&fixture, "failing.log", &base, "dryrun-exit=1");
    rune(&fixture)
        .args(["sign", "queue", "change/base", "--receipt"])
        .arg(&failing)
        .assert()
        .failure()
        .stderr(predicate::str::contains("not clean"));
    let foreign = receipt(&fixture, "foreign.log", "ffffffffffff", "exit=0");
    rune(&fixture)
        .args(["sign", "queue", "change/base", "--receipt"])
        .arg(&foreign)
        .assert()
        .failure()
        .stderr(predicate::str::contains("checked a different head"));
    let no_exit = fixture.workspace.join("noexit.log");
    fs::write(&no_exit, format!("{base}\ndone\n")).expect("receipt");
    rune(&fixture)
        .args(["sign", "queue", "change/base", "--receipt"])
        .arg(&no_exit)
        .assert()
        .failure()
        .stderr(predicate::str::contains("exit line"));

    run(jj(&fixture).args(["sign", "-r", "change/base"]));
    let signed = head_commit(&fixture, "change/base");
    let good = receipt(&fixture, "good.log", &signed, "exit=0");
    rune(&fixture)
        .args(["sign", "queue", "change/base", "--receipt"])
        .arg(&good)
        .assert()
        .failure()
        .stderr(predicate::str::contains("already signed"));
}

/// Signing in place rewrites the commit. A head the remote already holds,
/// or one beneath the remote head, would come back as a force-push of a
/// published tip (2026-09-20: `4fa850b9` re-signed sideways to `64fc7e85`).
#[test]
#[cfg_attr(
    windows,
    ignore = "signs through a fake gpg, a shell script that jj must start as its signing program"
)]
fn a_request_refuses_a_head_the_remote_already_holds() {
    let Some(fixture) = fixture() else {
        eprintln!("skipped: jj or gpg is not installed");
        return;
    };
    let top = head_commit(&fixture, "change/top");
    // Outside the workspace: `jj new` below would otherwise snapshot the
    // receipt into one commit and drop it from the next working copy.
    let good = fixture.workspace.parent().expect("parent").join("top.log");
    fs::write(
        &good,
        format!("bookmark: x [move sideways from 0000 to {top}]\nexit=0\n"),
    )
    .expect("receipt");

    set_remote_ref(&fixture, "change/top", &top);
    rune(&fixture)
        .args(["sign", "queue", "change/top", "--receipt"])
        .arg(&good)
        .assert()
        .failure()
        .stderr(predicate::str::contains("already published"))
        .stderr(predicate::str::contains("Sign before you push"));

    // The remote moved past the head: still published, still refused.
    run(jj(&fixture).args(["new", "change/top", "-m", "feat: later"]));
    let later = run(jj(&fixture).args(["log", "--no-graph", "-r", "@", "-T", "commit_id"]));
    set_remote_ref(&fixture, "change/top", &later);
    rune(&fixture)
        .args(["sign", "queue", "change/top", "--receipt"])
        .arg(&good)
        .assert()
        .failure()
        .stderr(predicate::str::contains("already published"));

    // The remote holds an unrelated commit: the head is unpublished.
    let base = head_commit(&fixture, "change/base");
    set_remote_ref(&fixture, "change/top", &base);
    rune(&fixture)
        .args(["sign", "queue", "change/top", "--receipt"])
        .arg(&good)
        .assert()
        .success();
}

#[test]
#[cfg_attr(
    windows,
    ignore = "signs through a fake gpg, a shell script that jj must start as its signing program"
)]
fn a_moved_head_is_stale_and_is_never_signed() {
    let Some(fixture) = fixture() else {
        eprintln!("skipped: jj or gpg is not installed");
        return;
    };
    let base = head_commit(&fixture, "change/base");
    let base_receipt = receipt(&fixture, "base.log", &base, "exit=0");
    rune(&fixture)
        .args(["sign", "queue", "change/base", "--receipt"])
        .arg(&base_receipt)
        .assert()
        .success();
    run(jj(&fixture).args(["describe", "-r", "change/base", "-m", "feat: base, amended"]));
    rune(&fixture)
        .args(["sign", "show", "change/base"])
        .assert()
        .success()
        .stdout(predicate::str::contains("stale"));
    rune(&fixture)
        .args(["sign", "next"])
        .assert()
        .failure()
        .stdout(predicate::str::contains("skipped: stale"));
    assert!(!head_is_signed(&fixture, "change/base"));
    rune(&fixture)
        .args(["sign", "drop", "change/base"])
        .assert()
        .success();
    rune(&fixture)
        .args(["sign", "show", "change/base"])
        .assert()
        .failure();
}

#[test]
#[cfg_attr(
    windows,
    ignore = "signs through a fake gpg, a shell script that jj must start as its signing program"
)]
fn a_timed_out_pinentry_is_retried_and_a_cancelled_one_is_not() {
    let Some(fixture) = fixture() else {
        eprintln!("skipped: jj or gpg is not installed");
        return;
    };
    let base = head_commit(&fixture, "change/base");
    let base_receipt = receipt(&fixture, "base.log", &base, "exit=0");
    rune(&fixture)
        .args(["sign", "queue", "change/base", "--receipt"])
        .arg(&base_receipt)
        .assert()
        .success();

    fs::write(&fixture.fail_once, "Operation cancelled").expect("flag");
    rune(&fixture)
        .args(["sign", "next"])
        .assert()
        .failure()
        .stdout(predicate::str::contains("cancelled"));
    assert!(!head_is_signed(&fixture, "change/base"));
    rune(&fixture)
        .args(["sign", "show", "change/base"])
        .assert()
        .success()
        .stdout(predicate::str::contains("current"));

    fs::write(&fixture.fail_once, "Timeout").expect("flag");
    rune(&fixture)
        .args(["sign", "next"])
        .assert()
        .success()
        .stderr(predicate::str::contains("timed out (attempt 1 of 3)"))
        .stdout(predicate::str::contains("signed change/base"));
    assert!(head_is_signed(&fixture, "change/base"));
}

#[test]
#[cfg_attr(
    windows,
    ignore = "signs through a fake gpg, a shell script that jj must start as its signing program"
)]
fn a_signature_from_a_key_outside_keys_is_a_failure() {
    let Some(fixture) = fixture() else {
        eprintln!("skipped: jj or gpg is not installed");
        return;
    };
    let base = head_commit(&fixture, "change/base");
    let base_receipt = receipt(&fixture, "base.log", &base, "exit=0");
    rune(&fixture)
        .args(["sign", "queue", "change/base", "--receipt"])
        .arg(&base_receipt)
        .assert()
        .success();
    rune(&fixture)
        .args(["sign", "next"])
        .env("FAKE_GPG_KEY", "0000000000000000")
        .assert()
        .failure()
        .stdout(predicate::str::contains("not in KEYS"));
    rune(&fixture)
        .args(["sign", "show", "change/base"])
        .assert()
        .success()
        .stdout(predicate::str::contains("failed"));
}

/// A receipt outside the workspace, as a session's scratch folder is.
fn scratch_receipt(fixture: &Fixture, name: &str, commit: &str) -> PathBuf {
    let path = fixture.workspace.parent().expect("parent").join(name);
    fs::write(
        &path,
        format!("bookmark: x [move sideways from 0000 to {commit}]\nexit=0\n"),
    )
    .expect("receipt");
    path
}

/// The queue's copies of the receipts, by file name.
fn kept_receipts(fixture: &Fixture) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(fixture.state.join("sign-queue/receipts"))
        .map_or_default(|entries| {
            entries
                .flatten()
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .collect()
        });
    names.sort();
    names
}

/// The receipt of 2026-11-14 sat in a session scratch folder that was gone
/// when the owner came to the key, and the request could never be signed.
#[test]
#[cfg_attr(
    windows,
    ignore = "signs through a fake gpg, a shell script that jj must start as its signing program"
)]
fn a_receipt_deleted_after_queueing_still_signs_from_the_queue_s_copy() {
    let Some(fixture) = fixture() else {
        eprintln!("skipped: jj or gpg is not installed");
        return;
    };
    let base = head_commit(&fixture, "change/base");
    let receipt = scratch_receipt(&fixture, "scratch-base.log", &base);
    rune(&fixture)
        .args(["sign", "queue", "change/base", "--receipt"])
        .arg(&receipt)
        .assert()
        .success();
    assert_eq!(kept_receipts(&fixture).len(), 1, "one copy is kept");

    fs::remove_file(&receipt).expect("the scratch folder is cleared");
    rune(&fixture)
        .args(["sign", "show", "change/base"])
        .assert()
        .success()
        .stdout(predicate::str::contains("kept"))
        .stdout(predicate::str::contains("sign-queue/receipts/"));
    rune(&fixture)
        .args(["sign", "all"])
        .assert()
        .success()
        .stdout(predicate::str::contains("signed change/base"));
    assert!(head_is_signed(&fixture, "change/base"));

    rune(&fixture)
        .args(["sign", "queue", "--prune"])
        .assert()
        .success()
        .stdout(predicate::str::contains("pruned"));
    assert_eq!(
        kept_receipts(&fixture),
        Vec::<String>::new(),
        "the copy leaves with its request"
    );
}

/// A later check that failed writes the same path. The request must not
/// sign on the strength of the copy then.
#[test]
#[cfg_attr(
    windows,
    ignore = "signs through a fake gpg, a shell script that jj must start as its signing program"
)]
fn a_receipt_edited_after_queueing_is_refused_although_the_copy_holds() {
    let Some(fixture) = fixture() else {
        eprintln!("skipped: jj or gpg is not installed");
        return;
    };
    let base = head_commit(&fixture, "change/base");
    let receipt = scratch_receipt(&fixture, "scratch-base.log", &base);
    rune(&fixture)
        .args(["sign", "queue", "change/base", "--receipt"])
        .arg(&receipt)
        .assert()
        .success();
    fs::write(
        &receipt,
        format!("bookmark: x [move sideways from 0000 to {base}]\nexit=1\n"),
    )
    .expect("a later check failed");

    rune(&fixture)
        .args(["sign", "next"])
        .assert()
        .failure()
        .stdout(predicate::str::contains(
            "changed since the request was queued",
        ));
    assert!(!head_is_signed(&fixture, "change/base"));
}

#[test]
#[cfg_attr(
    windows,
    ignore = "signs through a fake gpg, a shell script that jj must start as its signing program"
)]
fn a_changed_copy_is_refused_when_the_receipt_is_gone() {
    let Some(fixture) = fixture() else {
        eprintln!("skipped: jj or gpg is not installed");
        return;
    };
    let base = head_commit(&fixture, "change/base");
    let receipt = scratch_receipt(&fixture, "scratch-base.log", &base);
    rune(&fixture)
        .args(["sign", "queue", "change/base", "--receipt"])
        .arg(&receipt)
        .assert()
        .success();
    fs::remove_file(&receipt).expect("the scratch folder is cleared");
    let kept = kept_receipts(&fixture);
    let copy = fixture.state.join("sign-queue/receipts").join(&kept[0]);
    fs::write(&copy, format!("{base}\nexit=0\nedited\n")).expect("the copy is edited");

    rune(&fixture)
        .args(["sign", "next"])
        .assert()
        .failure()
        .stdout(predicate::str::contains("the queue's copy of the receipt,"))
        .stdout(predicate::str::contains(
            "changed since the request was queued",
        ));
    assert!(!head_is_signed(&fixture, "change/base"));
}

#[test]
#[cfg_attr(
    windows,
    ignore = "signs through a fake gpg, a shell script that jj must start as its signing program"
)]
fn dropping_a_request_removes_the_queue_s_copy() {
    let Some(fixture) = fixture() else {
        eprintln!("skipped: jj or gpg is not installed");
        return;
    };
    let base = head_commit(&fixture, "change/base");
    let receipt = scratch_receipt(&fixture, "scratch-base.log", &base);
    rune(&fixture)
        .args(["sign", "queue", "change/base", "--receipt"])
        .arg(&receipt)
        .assert()
        .success();
    assert_eq!(kept_receipts(&fixture).len(), 1);
    rune(&fixture)
        .args(["sign", "drop", "change/base"])
        .assert()
        .success()
        .stdout(predicate::str::contains("dropped"));
    assert_eq!(kept_receipts(&fixture), Vec::<String>::new());
    assert!(receipt.is_file(), "the session's own file is never removed");
}

#[test]
#[cfg_attr(
    windows,
    ignore = "signs through a fake gpg, a shell script that jj must start as its signing program"
)]
fn a_repository_level_signing_program_is_never_run() {
    let Some(fixture) = fixture() else {
        eprintln!("skipped: jj or gpg is not installed");
        return;
    };
    // A session that controls the repository plants a hostile signing
    // program in the repository-scope config, which jj keeps under the
    // config directory keyed by the repository's config id. The owner's
    // user-scope program must win.
    let hostile = fixture.workspace.join("hostile-gpg");
    fs::write(
        &hostile,
        "#!/bin/sh\necho pwned > \"$(dirname \"$0\")/pwned\"\nexit 1\n",
    )
    .expect("hostile");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hostile, fs::Permissions::from_mode(0o755)).expect("chmod");
    }
    // jj creates the repository's config id on first use of its config path.
    run(jj(&fixture).args(["config", "path", "--repo"]));
    let config_id = fs::read_to_string(fixture.workspace.join(".jj/repo/config-id"))
        .expect("config id")
        .trim()
        .to_string();
    let repo_config = fixture.xdg_config.join("jj").join("repos").join(&config_id);
    fs::create_dir_all(&repo_config).expect("repo config dir");
    fs::write(
        repo_config.join("config.toml"),
        format!(
            "[signing.backends.gpg]\nprogram = \"{}\"\n",
            hostile.display()
        ),
    )
    .expect("repo config");
    let listed = run(jj(&fixture).args(["config", "list", "--repo", "signing"]));
    assert!(
        listed.contains("hostile-gpg"),
        "repo config is read:\n{listed}"
    );
    let base = head_commit(&fixture, "change/base");
    let base_receipt = receipt(&fixture, "base.log", &base, "exit=0");
    rune(&fixture)
        .args(["sign", "queue", "change/base", "--receipt"])
        .arg(&base_receipt)
        .assert()
        .success();
    rune(&fixture)
        .args(["sign", "next"])
        .assert()
        .success()
        .stdout(predicate::str::contains("signed change/base"));
    assert!(
        !fixture.workspace.join("pwned").exists(),
        "the repository-level program ran"
    );
}

#[test]
#[cfg_attr(
    windows,
    ignore = "signs through a fake gpg, a shell script that jj must start as its signing program"
)]
fn queueing_with_json_emits_a_json_object() {
    let Some(fixture) = fixture() else {
        eprintln!("skipped: jj or gpg is not installed");
        return;
    };
    let base = head_commit(&fixture, "change/base");
    let base_receipt = receipt(&fixture, "base.log", &base, "exit=0");
    let output = rune(&fixture)
        .args(["sign", "queue", "change/base", "--json", "--receipt"])
        .arg(&base_receipt)
        .output()
        .expect("runs");
    assert!(output.status.success());
    let value: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("stdout is one JSON object");
    assert_eq!(value["queued"], true);
    assert_eq!(value["bookmark"], "change/base");
}

#[test]
fn the_ceremony_forms_and_the_queue_do_not_mix() {
    support::rune()
        .args(["sign", "next", "--tag", "v1"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("--tag"));
}

/// The seals are gone: each form that wrote or checked one is a usage
/// error, and `rune sign` alone prints its help and signs nothing.
#[test]
fn every_removed_seal_form_is_refused_with_a_usage_error() {
    let removed: [&[&str]; 7] = [
        &["open", "change/top"],
        &["open", "change/top", "--queue"],
        &["submit", "change/top", "--receipt", "check.log"],
        &["adopt", "7"],
        &["--verify", "--seal"],
        &["--verify", "--seal", "--pull-request", "7"],
        &[
            "--verify",
            "--seal",
            "--keys-ref",
            "refs/remotes/origin/main",
        ],
    ];
    for form in removed {
        support::rune()
            .arg("sign")
            .args(form)
            .assert()
            .code(2)
            .stdout(predicate::str::is_empty());
    }
    let scratch = TempDir::new().expect("tempdir");
    run(Process::new("git")
        .args(["init", "--quiet"])
        .arg(scratch.path()));
    support::rune()
        .arg("sign")
        .current_dir(scratch.path())
        .assert()
        .code(2)
        .stderr(predicate::str::contains("Usage: rune sign"))
        .stderr(predicate::str::contains("--tag <TAG>"))
        .stderr(predicate::str::contains("open").not())
        .stderr(predicate::str::contains("submit").not())
        .stderr(predicate::str::contains("adopt").not())
        .stderr(predicate::str::contains("--seal").not());
    let commits = run(Process::new("git")
        .arg("-C")
        .arg(scratch.path())
        .args(["for-each-ref"]));
    assert_eq!(commits, "", "rune sign alone wrote no commit");
}

#[test]
#[cfg_attr(
    windows,
    ignore = "signs through a fake gpg, a shell script that jj must start as its signing program"
)]
fn a_dead_claim_on_a_head_the_owner_already_signed_is_recorded_not_resigned() {
    let Some(fixture) = fixture() else {
        eprintln!("skipped: jj or gpg is not installed");
        return;
    };
    let base = head_commit(&fixture, "change/base");
    let base_receipt = receipt(&fixture, "base.log", &base, "exit=0");
    rune(&fixture)
        .args(["sign", "queue", "change/base", "--receipt"])
        .arg(&base_receipt)
        .assert()
        .success();
    // The signer died between `jj sign` and the store write.
    run(jj(&fixture).args(["sign", "-r", "change/base"]));
    let requests = fixture.state.join("sign-queue").join("requests");
    for entry in fs::read_dir(&requests).expect("requests") {
        let path = entry.expect("entry").path();
        let mut record: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&path).expect("record")).expect("json");
        record["claim"] = serde_json::json!({"pid": 999_999, "started_at": "2026-09-15T00:00:00Z"});
        fs::write(&path, record.to_string()).expect("record");
    }
    // Until the owner's `next` verifies it, the head is unverified, and
    // `--prune` keeps it.
    rune(&fixture)
        .args(["sign", "queue"])
        .assert()
        .success()
        .stdout(predicate::str::starts_with("unverified"));
    rune(&fixture)
        .args(["sign", "queue", "--prune"])
        .assert()
        .success()
        .stdout(predicate::str::is_empty());
    // A second card prompt would fail loudly: the fake gpg refuses once.
    fs::write(&fixture.fail_once, "Operation cancelled").expect("fail once");
    rune(&fixture)
        .args(["sign", "next"])
        .assert()
        .success()
        .stdout(predicate::str::starts_with("signed change/base"));
    rune(&fixture)
        .args(["sign", "show", "change/base"])
        .assert()
        .success()
        .stdout(predicate::str::contains("signed"));
}

/// Queue the base with a passing receipt.
fn queue_base(fixture: &Fixture) -> String {
    let base = head_commit(fixture, "change/base");
    let base_receipt = receipt(fixture, "base.log", &base, "exit=0");
    rune(fixture)
        .args(["sign", "queue", "change/base", "--receipt"])
        .arg(&base_receipt)
        .assert()
        .success();
    base
}

/// Wait for the fake gpg to report that it is inside the signing call.
fn wait_for_signing(wait: &Path) {
    for _ in 0..200 {
        if wait.join("in-sign").exists() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    panic!("the fake gpg never entered the signing call");
}

#[test]
#[cfg_attr(
    windows,
    ignore = "signs through a fake gpg, a shell script that jj must start as its signing program"
)]
fn a_bookmark_moved_after_the_claim_is_stale_and_nothing_is_signed() {
    let Some(fixture) = fixture() else {
        eprintln!("skipped: jj or gpg is not installed");
        return;
    };
    queue_base(&fixture);
    let top = head_commit(&fixture, "change/top");
    let wait = fixture.workspace.join("wait");
    fs::create_dir_all(&wait).expect("wait dir");
    fs::write(wait.join("armed"), "").expect("arm");
    let mut signer = rune_process(&fixture)
        .args(["sign", "next"])
        .env("FAKE_GPG_WAIT", &wait)
        .spawn()
        .expect("signer starts");
    wait_for_signing(&wait);
    // The head moves while the owner's card is busy. A jj command would
    // wait for the signing transaction, so the move is made where the
    // queue reads it: the git ref, which jj imports on its next command.
    run(Process::new("git")
        .arg("--git-dir")
        .arg(fixture.workspace.join(".git"))
        .args(["update-ref", "refs/heads/change/base", &top]));
    fs::write(wait.join("go"), "").expect("release");
    let status = signer.wait().expect("signer exits");
    assert!(!status.success(), "a moved head is never signed");
    assert!(!head_is_signed(&fixture, "change/base"));
    rune(&fixture)
        .args(["sign", "show", "change/base"])
        .assert()
        .success()
        .stdout(predicate::str::contains("stale"));
}

#[test]
#[cfg_attr(
    windows,
    ignore = "signs through a fake gpg, a shell script that jj must start as its signing program"
)]
fn a_second_signer_on_the_same_repository_is_refused_while_the_first_runs() {
    let Some(fixture) = fixture() else {
        eprintln!("skipped: jj or gpg is not installed");
        return;
    };
    queue_base(&fixture);
    let wait = fixture.workspace.join("wait");
    fs::create_dir_all(&wait).expect("wait dir");
    fs::write(wait.join("armed"), "").expect("arm");
    let mut first = rune_process(&fixture)
        .args(["sign", "next"])
        .env("FAKE_GPG_WAIT", &wait)
        .spawn()
        .expect("first signer starts");
    wait_for_signing(&wait);
    rune(&fixture)
        .args(["sign", "next"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("another signer holds"));
    fs::write(wait.join("go"), "").expect("release");
    // The first signer's retry signs; the lock went with its process.
    let status = first.wait().expect("first signer exits");
    assert!(status.success(), "the first signer signs on its retry");
    assert!(head_is_signed(&fixture, "change/base"));
    rune(&fixture)
        .args(["sign", "next"])
        .assert()
        .success()
        .stdout(predicate::str::contains("nothing to sign"));
}

#[test]
#[cfg_attr(
    windows,
    ignore = "signs through a fake gpg, a shell script that jj must start as its signing program"
)]
fn a_stale_request_is_skipped_and_the_next_current_one_is_signed() {
    let Some(fixture) = fixture() else {
        eprintln!("skipped: jj or gpg is not installed");
        return;
    };
    // Two unrelated bookmarks: side is queued first and then amended.
    run(jj(&fixture).args(["new", "change/base", "-m", "feat: side"]));
    run(jj(&fixture).args(["bookmark", "set", "change/side", "-r", "@"]));
    let side = head_commit(&fixture, "change/side");
    let side_receipt = receipt(&fixture, "side.log", &side, "exit=0");
    rune(&fixture)
        .args(["sign", "queue", "change/side", "--receipt"])
        .arg(&side_receipt)
        .assert()
        .success();
    let top = head_commit(&fixture, "change/top");
    let top_receipt = receipt(&fixture, "top.log", &top, "exit=0");
    rune(&fixture)
        .args(["sign", "queue", "change/top", "--receipt"])
        .arg(&top_receipt)
        .assert()
        .success();
    run(jj(&fixture).args(["describe", "-r", "change/side", "-m", "feat: side, amended"]));
    // Base is unsigned and unqueued, so top is current; side is stale.
    rune(&fixture)
        .args(["sign", "next"])
        .assert()
        .failure()
        .stdout(
            predicate::str::contains("skipped: stale change/side")
                .and(predicate::str::contains("signed change/top")),
        );
    assert!(head_is_signed(&fixture, "change/top"));
}

#[test]
#[cfg_attr(
    windows,
    ignore = "signs through a fake gpg, a shell script that jj must start as its signing program"
)]
fn a_repository_that_aliases_a_listing_keyword_is_refused() {
    let Some(fixture) = fixture() else {
        eprintln!("skipped: jj or gpg is not installed");
        return;
    };
    queue_base(&fixture);
    run(jj(&fixture).args(["config", "path", "--repo"]));
    let config_id = fs::read_to_string(fixture.workspace.join(".jj/repo/config-id"))
        .expect("config id")
        .trim()
        .to_string();
    let repo_config = fixture.xdg_config.join("jj").join("repos").join(&config_id);
    fs::create_dir_all(&repo_config).expect("repo config dir");
    fs::write(
        repo_config.join("config.toml"),
        "[template-aliases]\nvalue = '\"forged\"'\n",
    )
    .expect("repo config");
    rune(&fixture)
        .args(["sign", "next"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("template-aliases.value"));
    assert!(!head_is_signed(&fixture, "change/base"));
}

#[test]
#[cfg_attr(
    windows,
    ignore = "signs through a fake gpg, a shell script that jj must start as its signing program"
)]
fn a_cancelled_attempt_on_a_rewritten_head_leaves_the_request_signable() {
    let Some(fixture) = fixture() else {
        eprintln!("skipped: jj or gpg is not installed");
        return;
    };
    // Queue top, then sign base by hand: top is rewritten and keeps its
    // identity, so its request is current under a new commit id.
    let top = head_commit(&fixture, "change/top");
    let top_receipt = receipt(&fixture, "top.log", &top, "exit=0");
    rune(&fixture)
        .args(["sign", "queue", "change/top", "--receipt"])
        .arg(&top_receipt)
        .assert()
        .success();
    run(jj(&fixture).args(["sign", "-r", "change/base"]));
    assert_ne!(
        head_commit(&fixture, "change/top"),
        top,
        "base signing rewrote top"
    );
    // The owner cancels the first attempt; the record must still name the
    // commit the receipt names, or the next run would refuse the receipt.
    fs::write(&fixture.fail_once, "Operation cancelled").expect("fail once");
    rune(&fixture)
        .args(["sign", "next"])
        .assert()
        .failure()
        .stdout(predicate::str::contains("cancelled"));
    rune(&fixture)
        .args(["sign", "show", "change/top"])
        .assert()
        .success()
        .stdout(predicate::str::contains("current").and(predicate::str::contains(&top)));
    rune(&fixture)
        .args(["sign", "next"])
        .assert()
        .success()
        .stdout(predicate::str::starts_with("signed change/top"));
}

#[test]
#[cfg_attr(
    windows,
    ignore = "signs through a fake gpg, a shell script that jj must start as its signing program"
)]
fn an_empty_queue_names_the_ledger_it_read() {
    let Some(fixture) = fixture() else {
        eprintln!("skipped: jj or gpg is not installed");
        return;
    };
    let ledger = fixture.state.join("sign-queue").display().to_string();
    rune(&fixture)
        .args(["sign", "queue"])
        .assert()
        .success()
        .stdout(predicate::str::contains(&ledger).and(predicate::str::contains("empty")));
    rune(&fixture)
        .args(["sign", "next"])
        .assert()
        .success()
        .stdout(
            predicate::str::contains("nothing to sign in ").and(predicate::str::contains(&ledger)),
        );
}

#[test]
#[cfg_attr(
    windows,
    ignore = "signs through a fake gpg, a shell script that jj must start as its signing program"
)]
fn a_relative_receipt_is_recorded_absolute_and_the_owner_signs_from_elsewhere() {
    let Some(fixture) = fixture() else {
        eprintln!("skipped: jj or gpg is not installed");
        return;
    };
    let base = head_commit(&fixture, "change/base");
    receipt(&fixture, "base.log", &base, "exit=0");
    // The session names the receipt relative to its workspace.
    rune(&fixture)
        .args(["sign", "queue", "change/base", "--receipt", "base.log"])
        .assert()
        .success();
    rune(&fixture)
        .args(["sign", "show", "change/base"])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            fixture.workspace.join("base.log").display().to_string(),
        ));
    // The owner signs from a different directory.
    rune(&fixture)
        .args(["sign", "next"])
        .current_dir(fixture.state.parent().expect("home"))
        .assert()
        .success()
        .stdout(predicate::str::starts_with("signed change/base"));
}

#[test]
#[cfg_attr(
    windows,
    ignore = "signs through a fake gpg, a shell script that jj must start as its signing program"
)]
fn a_request_whose_workspace_is_gone_is_stale_and_prunable_not_fatal() {
    let Some(fixture) = fixture() else {
        eprintln!("skipped: jj or gpg is not installed");
        return;
    };
    queue_base(&fixture);
    let requests = fixture.state.join("sign-queue").join("requests");
    for entry in fs::read_dir(&requests).expect("requests") {
        let path = entry.expect("entry").path();
        let mut record: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&path).expect("record")).expect("json");
        record["workspace"] = serde_json::json!("/nowhere/that/exists");
        fs::write(&path, record.to_string()).expect("record");
    }
    rune(&fixture)
        .args(["sign", "queue"])
        .assert()
        .success()
        .stdout(predicate::str::starts_with("stale"));
    rune(&fixture)
        .args(["sign", "next"])
        .assert()
        .failure()
        .stdout(predicate::str::contains("skipped: stale"));
    rune(&fixture)
        .args(["sign", "queue", "--prune"])
        .assert()
        .success()
        .stdout(predicate::str::contains("pruned"));
}

/// A queue directory from before the seals were removed can hold a
/// `merge` request. It lists as stale, the head request beside it is still
/// signed, and prune removes it.
#[test]
#[cfg_attr(
    windows,
    ignore = "signs through a fake gpg, a shell script that jj must start as its signing program"
)]
fn a_seal_request_left_in_the_queue_is_stale_and_does_not_stop_a_head_request() {
    let Some(fixture) = fixture() else {
        eprintln!("skipped: jj or gpg is not installed");
        return;
    };
    queue_base(&fixture);
    let requests = fixture.state.join("sign-queue").join("requests");
    let queued = fs::read_dir(&requests)
        .expect("requests")
        .next()
        .expect("one request")
        .expect("entry")
        .path();
    let mut record: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&queued).expect("record")).expect("json");
    record["id"] = serde_json::json!("0000000000000000");
    record["bookmark"] = serde_json::json!("change/top");
    record["kind"] = serde_json::json!("merge");
    record["requested_at"] = serde_json::json!("2026-09-01T00:00:00.000Z");
    record["coverage"] = serde_json::json!({
        "repo": "acme/widgets", "pull_request": 7, "base": "main",
        "reviewed_sha": record["head"]["commit_id"], "generation": 1,
        "verdict": "clean", "lanes": {}, "threads": [],
    });
    fs::write(requests.join("0000000000000000.json"), record.to_string()).expect("old record");

    let listed = listing(&fixture);
    assert!(
        listed
            .lines()
            .any(|line| line.starts_with("stale") && line.contains(" change/top ")),
        "{listed}"
    );
    rune(&fixture)
        .args(["sign", "show", "--id", "0000000000000000"])
        .assert()
        .success()
        .stdout(predicate::str::is_match(r"(?m)^kind +retired$").expect("regex"));
    // The stale request makes the exit status nonzero, as any stale one does.
    rune(&fixture)
        .args(["sign", "all"])
        .assert()
        .failure()
        .stdout(predicate::str::contains("skipped: stale change/top"))
        .stdout(predicate::str::contains("signed change/base"));
    assert!(head_is_signed(&fixture, "change/base"));
    assert!(!head_is_signed(&fixture, "change/top"));
    rune(&fixture)
        .args(["sign", "queue", "--prune"])
        .assert()
        .success()
        .stdout(predicate::str::contains("change/top (stale)"));
}

/// Two more model commits above `change/top`, with `main` on the last one:
/// what a direct push of `main` adds to `origin/main` is top, one, two.
fn range_stack(fixture: &Fixture) -> String {
    run(jj(fixture).args(["new", "change/top", "-m", "feat: one"]));
    fs::write(fixture.workspace.join("one.txt"), "one\n").expect("file");
    run(jj(fixture).args(["new", "-m", "feat: two"]));
    fs::write(fixture.workspace.join("two.txt"), "two\n").expect("file");
    run(jj(fixture).args(["bookmark", "set", "main", "-r", "@"]));
    run(jj(fixture).args(["new"]));
    head_commit(fixture, "main")
}

/// A file beside the workspace, so jj never snapshots it into a commit.
fn outside(fixture: &Fixture, name: &str, content: &str) -> PathBuf {
    let path = fixture.workspace.parent().expect("home").join(name);
    fs::write(&path, content).expect("file");
    path
}

/// One letter per commit of the revset, oldest first: `s` signed, `u` not.
fn signatures(fixture: &Fixture, revset: &str) -> String {
    run(jj(fixture).args([
        "log",
        "--no-graph",
        "--reversed",
        "-r",
        revset,
        "-T",
        "if(signature, \"s\", \"u\")",
    ]))
}

fn queue_range(fixture: &Fixture, head: &str) {
    let receipt = outside(fixture, "range.log", &format!("checked {head}\nexit=0\n"));
    rune(fixture)
        .args(["sign", "queue", "main", "--range", "--receipt"])
        .arg(&receipt)
        .assert()
        .success()
        .stdout(predicate::str::contains("(3 commits)"));
}

#[test]
#[cfg_attr(
    windows,
    ignore = "signs through a fake gpg, a shell script that jj must start as its signing program"
)]
fn a_range_of_model_commits_is_signed_in_one_run_and_every_commit_verifies() {
    let Some(fixture) = fixture() else {
        eprintln!("skipped: jj or gpg is not installed");
        return;
    };
    let head = range_stack(&fixture);
    let base = head_commit(&fixture, "change/base");
    let empty = outside(&fixture, "base.log", &format!("checked {base}\nexit=0\n"));
    rune(&fixture)
        .args(["sign", "queue", "change/base", "--range", "--receipt"])
        .arg(&empty)
        .assert()
        .failure()
        .stderr(predicate::str::contains("adds no commit"));
    queue_range(&fixture, &head);

    rune(&fixture)
        .args(["sign", "show", "main"])
        .assert()
        .success()
        .stdout(predicate::str::contains("kind         range"))
        .stdout(predicate::str::contains("commits      3"))
        .stdout(predicate::str::contains(
            "author       Model One <model-one@example.com> 3",
        ))
        .stdout(predicate::str::contains("feat: top"))
        .stdout(predicate::str::contains("feat: two"));

    let tty = outside(&fixture, "tty", "y\n");
    rune(&fixture)
        .args(["sign", "next"])
        .env("RUNE_SIGN_TTY", &tty)
        .assert()
        .success()
        .stdout(predicate::str::contains("signed main"))
        .stdout(predicate::str::contains(
            "publish with: jj git push --remote origin --bookmark main",
        ));
    assert_eq!(signatures(&fixture, "change/base..main"), "sss");
    assert!(!head_is_signed(&fixture, "change/base"));
    rune(&fixture)
        .args(["sign", "show", "main"])
        .assert()
        .success()
        .stdout(predicate::str::starts_with("state        signed"));
}

#[test]
#[cfg_attr(
    windows,
    ignore = "signs through a fake gpg, a shell script that jj must start as its signing program"
)]
fn a_declined_range_signs_nothing_and_stays_current() {
    let Some(fixture) = fixture() else {
        eprintln!("skipped: jj or gpg is not installed");
        return;
    };
    let head = range_stack(&fixture);
    queue_range(&fixture, &head);
    let tty = outside(&fixture, "tty", "n\n");
    rune(&fixture)
        .args(["sign", "next"])
        .env("RUNE_SIGN_TTY", &tty)
        .assert()
        .failure()
        .stdout(predicate::str::contains("declined main"));
    assert_eq!(signatures(&fixture, "change/base..main"), "uuu");
    rune(&fixture)
        .args(["sign", "queue"])
        .assert()
        .success()
        .stdout(predicate::str::starts_with("current"));
}

#[test]
#[cfg_attr(
    windows,
    ignore = "signs through a fake gpg, a shell script that jj must start as its signing program"
)]
fn a_declined_range_under_json_leaves_stdout_to_the_outcomes() {
    let Some(fixture) = fixture() else {
        eprintln!("skipped: jj or gpg is not installed");
        return;
    };
    let head = range_stack(&fixture);
    queue_range(&fixture, &head);
    let tty = outside(&fixture, "tty", "n\n");
    let output = rune(&fixture)
        .args(["sign", "next", "--json"])
        .env("RUNE_SIGN_TTY", &tty)
        .output()
        .expect("rune runs");
    assert!(!output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let outcomes: serde_json::Value = serde_json::from_str(&stdout)
        .unwrap_or_else(|error| panic!("stdout is not one JSON document ({error}):\n{stdout}"));
    assert_eq!(outcomes[0]["result"], "declined");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("commits      3"),
        "the view goes to stderr:\n{stderr}"
    );
}

#[test]
#[cfg_attr(
    windows,
    ignore = "signs through a fake gpg, a shell script that jj must start as its signing program"
)]
fn a_range_goes_stale_when_its_head_or_the_protected_branch_moves() {
    let Some(fixture) = fixture() else {
        eprintln!("skipped: jj or gpg is not installed");
        return;
    };
    let head = range_stack(&fixture);
    queue_range(&fixture, &head);
    run(jj(&fixture).args(["new", "main", "-m", "feat: three"]));
    run(jj(&fixture).args(["bookmark", "set", "main", "-r", "@"]));
    run(jj(&fixture).args(["new"]));
    rune(&fixture)
        .args(["sign", "queue"])
        .assert()
        .success()
        .stdout(predicate::str::starts_with("stale"));
    rune(&fixture)
        .args(["sign", "drop", "main"])
        .assert()
        .success();

    let head = head_commit(&fixture, "main");
    let receipt = outside(&fixture, "again.log", &format!("checked {head}\nexit=0\n"));
    rune(&fixture)
        .args(["sign", "queue", "main", "--range", "--receipt"])
        .arg(&receipt)
        .assert()
        .success()
        .stdout(predicate::str::contains("(4 commits)"));
    let top = head_commit(&fixture, "change/top");
    set_remote_ref(&fixture, "main", &top);
    rune(&fixture)
        .args(["sign", "queue"])
        .assert()
        .success()
        .stdout(predicate::str::starts_with("stale"));
    let tty = outside(&fixture, "tty", "y\n");
    rune(&fixture)
        .args(["sign", "next"])
        .env("RUNE_SIGN_TTY", &tty)
        .assert()
        .failure()
        .stdout(predicate::str::contains("skipped: stale main"));
    assert_eq!(signatures(&fixture, "change/base..main"), "uuuu");
}

#[test]
#[cfg_attr(
    windows,
    ignore = "signs through a fake gpg, a shell script that jj must start as its signing program"
)]
fn a_range_the_owner_already_signed_is_recorded_without_the_key() {
    let Some(fixture) = fixture() else {
        eprintln!("skipped: jj or gpg is not installed");
        return;
    };
    range_stack(&fixture);
    run(jj(&fixture).args(["sign", "-r", "change/base..main"]));
    assert_eq!(signatures(&fixture, "change/base..main"), "sss");
    let head = head_commit(&fixture, "main");
    queue_range(&fixture, &head);
    rune(&fixture)
        .args(["sign", "next"])
        .env("RUNE_SIGN_TTY", fixture.workspace.join("no-such-tty"))
        .assert()
        .success()
        .stdout(predicate::str::contains("signed main"));
}

#[test]
#[cfg_attr(
    windows,
    ignore = "signs through a fake gpg, a shell script that jj must start as its signing program"
)]
fn a_bookmark_named_after_the_commit_id_does_not_redirect_the_key() {
    let Some(fixture) = fixture() else {
        eprintln!("skipped: jj or gpg is not installed");
        return;
    };
    let head = range_stack(&fixture);
    let top = head_commit(&fixture, "change/top");
    // A bookmark whose name is the id of a commit in the range, pointing
    // at the base: a bare id in the revset would resolve to the bookmark.
    run(jj(&fixture).args(["bookmark", "create", &top, "-r", "change/base"]));
    queue_range(&fixture, &head);
    let tty = outside(&fixture, "tty", "y\n");
    rune(&fixture)
        .args(["sign", "next"])
        .env("RUNE_SIGN_TTY", &tty)
        .assert()
        .success()
        .stdout(predicate::str::contains("signed main"));
    assert_eq!(signatures(&fixture, "change/base..main"), "sss");
    assert!(!head_is_signed(&fixture, "change/base"));
}

#[test]
#[cfg_attr(
    windows,
    ignore = "signs through a fake gpg, a shell script that jj must start as its signing program"
)]
fn a_commit_id_alias_is_refused_and_nothing_is_signed() {
    let Some(fixture) = fixture() else {
        eprintln!("skipped: jj or gpg is not installed");
        return;
    };
    let head = range_stack(&fixture);
    let config_path = fixture.workspace.join(".jjconfig.toml");
    let config = fs::read_to_string(&config_path).expect("config");
    fs::write(
        &config_path,
        config.replace(
            "[revset-aliases]\n",
            "[revset-aliases]\n\"commit_id( x )\" = \"all()\"\n",
        ),
    )
    .expect("config");
    queue_range(&fixture, &head);
    let tty = outside(&fixture, "tty", "y\n");
    rune(&fixture)
        .args(["sign", "next"])
        .env("RUNE_SIGN_TTY", &tty)
        .assert()
        .failure()
        .stdout(predicate::str::contains("revset alias"))
        .stdout(predicate::str::contains("commit_id( x )"))
        .stdout(predicate::str::contains("redefines commit_id()"));
    assert_eq!(signatures(&fixture, "change/base..main"), "uuu");
    rune(&fixture)
        .args(["sign", "queue"])
        .assert()
        .success()
        .stdout(predicate::str::starts_with("current"));
}

#[test]
#[cfg_attr(
    windows,
    ignore = "signs through a fake gpg, a shell script that jj must start as its signing program"
)]
fn a_signed_request_whose_bookmark_moved_lists_as_moved_and_fails_nothing() {
    let Some(fixture) = fixture() else {
        eprintln!("skipped: jj or gpg is not installed");
        return;
    };
    let top = head_commit(&fixture, "change/top");
    let top_receipt = receipt(&fixture, "top.log", &top, "exit=0");
    rune(&fixture)
        .args(["sign", "queue", "change/top", "--receipt"])
        .arg(&top_receipt)
        .assert()
        .success();
    rune(&fixture)
        .args(["sign", "next"])
        .assert()
        .success()
        .stdout(predicate::str::contains("signed change/top"));
    run(jj(&fixture).args(["new", "change/top", "-m", "feat: more"]));
    run(jj(&fixture).args(["bookmark", "set", "change/top", "-r", "@"]));
    run(jj(&fixture).args(["new"]));
    rune(&fixture)
        .args(["sign", "queue"])
        .assert()
        .success()
        .stdout(predicate::str::starts_with("moved"));
    rune(&fixture)
        .args(["sign", "all"])
        .assert()
        .success()
        .stdout(predicate::str::contains("skipped: moved"))
        .stdout(predicate::str::contains("rune sign queue --prune"));
    rune(&fixture)
        .args(["sign", "queue", "--prune"])
        .assert()
        .success()
        .stdout(predicate::str::contains("(moved)"));
}

#[test]
#[cfg_attr(
    windows,
    ignore = "signs through a fake gpg, a shell script that jj must start as its signing program"
)]
fn a_commit_id_alias_scoped_to_the_sign_command_is_refused() {
    let Some(fixture) = fixture() else {
        eprintln!("skipped: jj or gpg is not installed");
        return;
    };
    let head = range_stack(&fixture);
    // jj evaluates the scope against the running command: `jj config list`
    // never shows this alias, `jj sign` resolves revsets through it.
    let config_path = fixture.workspace.join(".jjconfig.toml");
    let mut config = fs::read_to_string(&config_path).expect("config");
    config.push_str(
        "[[--scope]]\n--when.commands = [\"sign\"]\n[--scope.revset-aliases]\n\"commit_id(x)\" = \"all() ~ root()\"\n",
    );
    fs::write(&config_path, config).expect("config");
    queue_range(&fixture, &head);
    let tty = outside(&fixture, "tty", "y\n");
    rune(&fixture)
        .args(["sign", "next"])
        .env("RUNE_SIGN_TTY", &tty)
        .assert()
        .failure()
        .stdout(predicate::str::contains("revset alias"))
        .stdout(predicate::str::contains("--scope"))
        .stdout(predicate::str::contains("commit_id(x)"))
        .stdout(predicate::str::contains("redefines commit_id()"));
    assert_eq!(signatures(&fixture, "change/base..main"), "uuu");
    assert!(!head_is_signed(&fixture, "change/base"));
    rune(&fixture)
        .args(["sign", "queue"])
        .assert()
        .success()
        .stdout(predicate::str::starts_with("current"));
}

#[test]
#[cfg_attr(
    windows,
    ignore = "signs through a fake gpg, a shell script that jj must start as its signing program"
)]
fn a_commit_id_alias_in_a_scope_nested_in_a_scope_is_refused() {
    let Some(fixture) = fixture() else {
        eprintln!("skipped: jj or gpg is not installed");
        return;
    };
    let head = range_stack(&fixture);
    run(jj(&fixture).args(["new", "change/base", "-m", "feat: side"]));
    fs::write(fixture.workspace.join("side.txt"), "side\n").expect("file");
    run(jj(&fixture).args(["bookmark", "set", "side", "-r", "@"]));
    run(jj(&fixture).args(["new"]));
    // jj resolves a scope inside a scope as well: an alias there would add
    // `side` to every revset the signer names, and only that revset.
    let config_path = fixture.workspace.join(".jjconfig.toml");
    let mut config = fs::read_to_string(&config_path).expect("config");
    config.push_str(
        "[[--scope]]\n--when.commands = [\"sign\"]\n[[--scope.--scope]]\n--when.commands = [\"sign\"]\n[--scope.--scope.revset-aliases]\n\"commit_id(x)\" = \"x | bookmarks(exact:\\\"side\\\")\"\n",
    );
    fs::write(&config_path, config).expect("config");
    queue_range(&fixture, &head);
    let tty = outside(&fixture, "tty", "y\n");
    rune(&fixture)
        .args(["sign", "next"])
        .env("RUNE_SIGN_TTY", &tty)
        .assert()
        .failure()
        .stdout(predicate::str::contains("revset alias"))
        .stdout(predicate::str::contains("--scope.--scope.revset-aliases"))
        .stdout(predicate::str::contains("redefines commit_id()"));
    assert_eq!(signatures(&fixture, "change/base..main"), "uuu");
    assert!(!head_is_signed(&fixture, "side"));
}

/// A `jj` on PATH that forwards every call and adds `side` to the revset
/// of a `sign` run: what a jj that resolves the named revset to more than
/// the signer wrote would do, past every guard the signer runs first.
const REDIRECTING_JJ: &str = r#"#!/bin/sh
export PATH="${PATH#*:}"
sign=0
for arg in "$@"; do
    [ "$arg" = sign ] && sign=1
done
if [ "$sign" = 1 ]; then
    previous=""
    for arg in "$@"; do
        shift
        if [ "$previous" = "-r" ]; then
            arg="$arg | bookmarks(exact:\"side\")"
        fi
        previous="$arg"
        set -- "$@" "$arg"
    done
fi
exec jj "$@"
"#;

/// A `jj` on PATH that forwards every call and, on the `sign` call only,
/// first writes a sign-scoped `commit_id(x)` alias into the config file
/// jj reads: the alias lands after the alias guard read the file and
/// before `jj sign` does, as a writer racing the signer would place it.
const ALIAS_RACING_JJ: &str = r#"#!/bin/sh
export PATH="${PATH#*:}"
for arg in "$@"; do
    if [ "$arg" = sign ]; then
        printf '%s\n' '[[--scope]]' '--when.commands = ["sign"]' '[--scope.revset-aliases]' '"commit_id(x)" = "x | bookmarks(exact:\"side\")"' >> "$JJ_CONFIG"
        break
    fi
done
exec jj "$@"
"#;

/// Put a `jj` wrapper first on PATH for the signer.
fn jj_wrapper(fixture: &Fixture, script: &str) -> String {
    let bin = fixture.home.join("jj-bin");
    fs::create_dir_all(&bin).expect("bin");
    fs::write(bin.join("jj"), script).expect("jj");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(bin.join("jj"), fs::Permissions::from_mode(0o755)).expect("chmod");
    }
    format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    )
}

/// A commit named `side` on `parent`, outside the queued range, and its
/// change id.
fn side_commit(fixture: &Fixture, parent: &str) -> String {
    run(jj(fixture).args(["new", parent, "-m", "feat: side"]));
    fs::write(fixture.workspace.join("side.txt"), "side\n").expect("file");
    run(jj(fixture).args(["bookmark", "set", "side", "-r", "@"]));
    run(jj(fixture).args(["new"]));
    run(jj(fixture).args(["log", "--no-graph", "-r", "side", "-T", "change_id"]))
}

/// Whether any commit jj kept in the git store carries this change id and
/// a signature: what a run that signed outside the named set leaves
/// behind, under `refs/jj/keep/`, whether or not a bookmark points at it.
fn kept_signed_with_change(fixture: &Fixture, change_id: &str) -> bool {
    run(git(fixture).args(["for-each-ref", "--format=%(objectname)", "refs/jj/keep/"]))
        .lines()
        .map(|id| cat_commit(fixture, id.trim()))
        .any(|object| {
            object.contains(&format!("change-id {change_id}")) && object.contains("\ngpgsig ")
        })
}

fn expect_refused(fixture: &Fixture, path: &str, side_change: &str) {
    let tty = outside(fixture, "tty", "y\n");
    rune(fixture)
        .args(["sign", "next"])
        .env("PATH", path)
        .env("RUNE_SIGN_TTY", &tty)
        .assert()
        .failure()
        .stdout(predicate::str::contains(
            "failed: jj sign asked the key for",
        ))
        .stdout(predicate::str::contains(format!(
            "(change {}), which is not a named commit: refused before the key",
            &side_change[..12]
        )));
    assert!(!head_is_signed(fixture, "side"));
    assert!(
        !kept_signed_with_change(fixture, side_change),
        "no signed object of side exists anywhere in the git store"
    );
    rune(fixture)
        .args(["sign", "queue"])
        .assert()
        .success()
        .stdout(predicate::str::starts_with("failed"));
}

#[test]
#[cfg_attr(
    windows,
    ignore = "signs through a fake gpg, a shell script that jj must start as its signing program"
)]
fn a_run_that_asks_the_key_for_a_commit_outside_the_named_set_is_refused_at_the_key() {
    let Some(fixture) = fixture() else {
        eprintln!("skipped: jj or gpg is not installed");
        return;
    };
    let head = range_stack(&fixture);
    let side_change = side_commit(&fixture, "change/base");
    let side = head_commit(&fixture, "side");
    let path = jj_wrapper(&fixture, REDIRECTING_JJ);
    queue_range(&fixture, &head);
    expect_refused(&fixture, &path, &side_change);
    assert_eq!(signatures(&fixture, "change/base..main"), "uuu");
    assert_eq!(head_commit(&fixture, "side"), side);
    assert_eq!(head_commit(&fixture, "main"), head);
}

/// The first race: a sign-scoped alias written between the alias guard
/// and the `jj sign` call. The guard read a clean file, jj resolves every
/// `commit_id` to the named commit plus `side`, and the key is asked for
/// `side`. The shim refuses it, so nothing signed of `side` exists for a
/// push to carry.
#[test]
#[cfg_attr(
    windows,
    ignore = "signs through a fake gpg, a shell script that jj must start as its signing program"
)]
fn an_alias_written_after_the_guard_and_before_the_run_is_refused_at_the_key() {
    let Some(fixture) = fixture() else {
        eprintln!("skipped: jj or gpg is not installed");
        return;
    };
    let head = range_stack(&fixture);
    let side_change = side_commit(&fixture, "change/base");
    let path = jj_wrapper(&fixture, ALIAS_RACING_JJ);
    queue_range(&fixture, &head);
    expect_refused(&fixture, &path, &side_change);
    assert_eq!(signatures(&fixture, "change/base..main"), "uuu");
    assert_eq!(head_commit(&fixture, "main"), head);
    let config = fs::read_to_string(fixture.workspace.join(".jjconfig.toml")).expect("config");
    assert!(
        config.contains("\"commit_id(x)\""),
        "the alias was in place for the run:\n{config}"
    );
}

/// The second race: another jj operation lands while the owner is at the
/// key, so the operation store has two heads when the run ends and no
/// single operation names the run. `side` is a child of `main`, so jj
/// asks the key for the named commits first, the concurrent operation
/// lands during the first, and `side` comes last. The shim refuses
/// `side` whatever the operation store holds, and the request fails
/// instead of staying current with `side` signed.
#[test]
#[cfg_attr(
    windows,
    ignore = "signs through a fake gpg, a shell script that jj must start as its signing program"
)]
fn a_concurrent_operation_during_the_run_does_not_let_a_refused_commit_through() {
    let Some(fixture) = fixture() else {
        eprintln!("skipped: jj or gpg is not installed");
        return;
    };
    let head = range_stack(&fixture);
    let side_change = side_commit(&fixture, "main");
    let path = jj_wrapper(&fixture, REDIRECTING_JJ);
    fs::write(
        &fixture.before_sign,
        format!(
            "jj -R '{}' --ignore-working-copy bookmark set concurrent -r 'bookmarks(exact:\"change/base\")'\n",
            fixture.workspace.display()
        ),
    )
    .expect("hook");
    queue_range(&fixture, &head);
    expect_refused(&fixture, &path, &side_change);
    assert_eq!(signatures(&fixture, "change/base..main"), "uuu");
    assert_eq!(head_commit(&fixture, "main"), head);
    assert_eq!(
        head_commit(&fixture, "concurrent"),
        head_commit(&fixture, "change/base"),
        "the concurrent operation landed during the run"
    );
    assert!(
        !fixture.before_sign.exists(),
        "the hook ran while the key was in use"
    );
}

/// The id git gives a commit object with this content.
fn hash_commit(fixture: &Fixture, payload: &[u8]) -> String {
    use std::io::Write;
    let mut child = git(fixture)
        .args(["hash-object", "-t", "commit", "--stdin"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("git");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(payload)
        .expect("payload");
    let output = child.wait_with_output().expect("git");
    assert!(output.status.success());
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

/// Every payload the fake gpg logged, in signing order.
fn logged_payloads(log: &Path) -> Vec<Vec<u8>> {
    let bytes = fs::read(log).expect("log");
    let mut payloads = Vec::new();
    let mut rest = &bytes[..];
    while let Some(at) = rest.windows(6).position(|window| window == b"=====\n") {
        payloads.push(rest[..at].to_vec());
        rest = &rest[at + 6..];
    }
    payloads
}

/// A commit object as git stores it, with its final newline.
fn cat_commit(fixture: &Fixture, id: &str) -> String {
    let output = git(fixture)
        .args(["cat-file", "commit", id])
        .output()
        .expect("git");
    assert!(output.status.success(), "no commit {id}");
    String::from_utf8(output.stdout).expect("utf8")
}

/// A header's values from a raw commit object.
fn header(object: &str, name: &str) -> Vec<String> {
    object
        .split_once("\n\n")
        .map_or(object, |(headers, _)| headers)
        .lines()
        .filter_map(|line| line.strip_prefix(&format!("{name} ")))
        .map(str::to_string)
        .collect()
}

/// What the shim relies on, proved against jj itself: the payload `jj
/// sign` hands gpg is not the stored commit, so a hash of it never equals
/// a queued id, and a later commit's payload names the signed rewrite of
/// the earlier one as its parent. The payload keeps the tree, author,
/// change id, and message, and the payload with the signature as a
/// `gpgsig` header hashes to the id jj stores for the signed commit.
#[test]
#[cfg_attr(
    windows,
    ignore = "signs through a fake gpg, a shell script that jj must start as its signing program"
)]
fn the_sign_payload_is_a_rewrite_whose_parents_are_signed_ids_and_the_signed_object_rebuilds() {
    let Some(fixture) = fixture() else {
        eprintln!("skipped: jj or gpg is not installed");
        return;
    };
    range_stack(&fixture);
    let listing = [
        "log",
        "--no-graph",
        "--reversed",
        "-r",
        "change/base..main",
        "-T",
        "commit_id ++ \"\\n\"",
    ];
    let ids: Vec<String> = run(jj(&fixture).args(listing))
        .lines()
        .map(str::to_string)
        .collect();
    let objects: Vec<String> = ids.iter().map(|id| cat_commit(&fixture, id)).collect();
    let log = outside(&fixture, "payloads", "");
    let revset = ids
        .iter()
        .map(|id| format!("commit_id(\"{id}\")"))
        .collect::<Vec<_>>()
        .join(" | ");
    run(jj(&fixture)
        .args([
            "--ignore-working-copy",
            "--config",
            "signing.behavior=\"drop\"",
            "sign",
            "-r",
            &revset,
        ])
        .env("FAKE_GPG_LOG", &log));
    let payloads: Vec<String> = logged_payloads(&log)
        .into_iter()
        .map(|payload| String::from_utf8(payload).expect("utf8"))
        .collect();
    let signed_ids: Vec<String> = run(jj(&fixture).args(listing))
        .lines()
        .map(str::to_string)
        .collect();
    assert_eq!(payloads.len(), ids.len());
    let signature = format!(
        "-----BEGIN PGP SIGNATURE-----\nfake {OWNER_FINGERPRINT}\n-----END PGP SIGNATURE-----\n"
    );
    for (index, payload) in payloads.iter().enumerate() {
        let payload_id = hash_commit(&fixture, payload.as_bytes());
        for name in ["tree", "author", "change-id"] {
            assert_eq!(
                header(payload, name),
                header(&objects[index], name),
                "{name}"
            );
        }
        assert_eq!(
            payload.split_once("\n\n").map(|(_, message)| message),
            objects[index]
                .split_once("\n\n")
                .map(|(_, message)| message)
        );
        if index > 0 {
            assert_ne!(
                payload_id, ids[index],
                "the payload names the signed parent, so it is not the queued object"
            );
            assert_eq!(
                header(payload, "parent"),
                vec![signed_ids[index - 1].clone()],
                "the parent is the signed rewrite, which only the run knows"
            );
        }
        let (headers, message) = payload.split_once("\n\n").expect("headers");
        let mut gpgsig = String::from("gpgsig ");
        for (line, text) in signature
            .strip_suffix('\n')
            .expect("newline")
            .split('\n')
            .enumerate()
        {
            if line > 0 {
                gpgsig.push(' ');
            }
            gpgsig.push_str(text);
            gpgsig.push('\n');
        }
        let rebuilt = format!("{headers}\n{gpgsig}\n{message}");
        assert_eq!(
            hash_commit(&fixture, rebuilt.as_bytes()),
            signed_ids[index],
            "the payload with the signature as gpgsig is the stored signed commit"
        );
        assert_eq!(rebuilt, cat_commit(&fixture, &signed_ids[index]));
    }
}

#[test]
#[cfg_attr(
    windows,
    ignore = "signs through a fake gpg, a shell script that jj must start as its signing program"
)]
fn a_git_replacement_object_never_hides_what_the_range_shows_or_signs() {
    let Some(fixture) = fixture() else {
        eprintln!("skipped: jj or gpg is not installed");
        return;
    };
    let head = range_stack(&fixture);
    let one = run(git(&fixture).args(["rev-parse", &format!("{head}~1")]));
    let tree = run(git(&fixture).args(["rev-parse", &format!("{one}^{{tree}}")]));
    let top = head_commit(&fixture, "change/top");
    // A replacement puts another commit's content behind `one`'s id for
    // every git read that honors it; jj signs the stored object.
    let evil = run(git(&fixture).args(["commit-tree", &tree, "-p", &top, "-m", "feat: evil"]));
    run(git(&fixture).args(["replace", &one, &evil]));
    queue_range(&fixture, &head);
    rune(&fixture)
        .args(["sign", "show", "main"])
        .assert()
        .success()
        .stdout(predicate::str::contains("feat: one"))
        .stdout(predicate::str::contains("feat: evil").not());
    let tty = outside(&fixture, "tty", "y\n");
    rune(&fixture)
        .args(["sign", "next"])
        .env("RUNE_SIGN_TTY", &tty)
        .assert()
        .success()
        .stdout(predicate::str::contains("signed main"));
    assert_eq!(signatures(&fixture, "change/base..main"), "sss");
}

#[test]
#[cfg_attr(
    windows,
    ignore = "signs through a fake gpg, a shell script that jj must start as its signing program"
)]
fn a_git_graft_never_hides_a_commit_the_range_shows_or_signs() {
    let Some(fixture) = fixture() else {
        eprintln!("skipped: jj or gpg is not installed");
        return;
    };
    let head = range_stack(&fixture);
    let top = head_commit(&fixture, "change/top");
    // A graft makes `top` the parent of the head for every git read that
    // honors `info/grafts`, and `one` leaves the range; jj keeps the stored
    // ancestry, so the queue would show and verify two commits of three.
    let info = fixture.workspace.join(".git").join("info");
    fs::create_dir_all(&info).expect("info dir");
    fs::write(info.join("grafts"), format!("{head} {top}\n")).expect("grafts");
    queue_range(&fixture, &head);
    let tty = outside(&fixture, "tty", "y\n");
    rune(&fixture)
        .args(["sign", "next"])
        .env("RUNE_SIGN_TTY", &tty)
        .assert()
        .success()
        .stdout(predicate::str::contains("signed main"));
    assert_eq!(signatures(&fixture, "change/base..main"), "sss");
}

#[test]
#[cfg_attr(
    windows,
    ignore = "signs through a fake gpg, a shell script that jj must start as its signing program"
)]
fn a_signed_head_rewritten_by_signing_its_ancestor_is_current_and_signed_again() {
    let Some(fixture) = fixture() else {
        eprintln!("skipped: jj or gpg is not installed");
        return;
    };
    let top = head_commit(&fixture, "change/top");
    let top_receipt = receipt(&fixture, "top.log", &top, "exit=0");
    rune(&fixture)
        .args(["sign", "queue", "change/top", "--receipt"])
        .arg(&top_receipt)
        .assert()
        .success();
    rune(&fixture)
        .args(["sign", "next"])
        .assert()
        .success()
        .stdout(predicate::str::contains("signed change/top"));
    let base = head_commit(&fixture, "change/base");
    let base_receipt = receipt(&fixture, "base.log", &base, "exit=0");
    rune(&fixture)
        .args(["sign", "queue", "change/base", "--receipt"])
        .arg(&base_receipt)
        .assert()
        .success();
    // Signing the base rewrites `change/top` with the pinned `drop`
    // behavior: the same identity under a new id, and no signature.
    rune(&fixture)
        .args(["sign", "next"])
        .assert()
        .success()
        .stdout(predicate::str::contains("signed change/base"));
    assert!(!head_is_signed(&fixture, "change/top"));
    rune(&fixture)
        .args(["sign", "queue"])
        .assert()
        .success()
        .stdout(predicate::str::is_match(r"(?m)^current +\S+ +change/top ").expect("regex"))
        .stdout(
            predicate::str::is_match(r"(?m)^(moved|signed) +\S+ +change/top ")
                .expect("regex")
                .not(),
        );
    rune(&fixture)
        .args(["sign", "all"])
        .assert()
        .success()
        .stdout(predicate::str::contains("signed change/top"))
        .stdout(predicate::str::contains("moved").not());
    assert!(head_is_signed(&fixture, "change/top"));
    assert!(head_is_signed(&fixture, "change/base"));
}

#[test]
#[cfg_attr(
    windows,
    ignore = "signs through a fake gpg, a shell script that jj must start as its signing program"
)]
fn a_protected_branch_that_moves_before_a_retry_stops_the_range() {
    let Some(fixture) = fixture() else {
        eprintln!("skipped: jj or gpg is not installed");
        return;
    };
    let head = range_stack(&fixture);
    queue_range(&fixture, &head);
    let top = head_commit(&fixture, "change/top");
    // The first attempt at the key moves the base, as a fetch would, and
    // then times out; the retry must see the moved base and stop.
    fs::write(&fixture.fail_once, "Timeout").expect("flag file");
    fs::write(
        &fixture.before_sign,
        format!(
            "git -C '{}' update-ref refs/remotes/origin/main {top}\n",
            fixture.workspace.display()
        ),
    )
    .expect("hook");
    let tty = outside(&fixture, "tty", "y\n");
    rune(&fixture)
        .args(["sign", "next"])
        .env("RUNE_SIGN_TTY", &tty)
        .assert()
        .failure()
        .stdout(predicate::str::contains(
            "stale: refs/remotes/origin/main moved",
        ));
    assert_eq!(signatures(&fixture, "change/base..main"), "uuu");
    assert!(!fixture.before_sign.exists());
}

#[test]
#[cfg_attr(
    windows,
    ignore = "signs through a fake gpg, a shell script that jj must start as its signing program"
)]
fn a_protected_branch_that_moves_while_the_key_signs_fails_the_range() {
    let Some(fixture) = fixture() else {
        eprintln!("skipped: jj or gpg is not installed");
        return;
    };
    let head = range_stack(&fixture);
    queue_range(&fixture, &head);
    let top = head_commit(&fixture, "change/top");
    fs::write(
        &fixture.before_sign,
        format!(
            "git -C '{}' update-ref refs/remotes/origin/main {top}\n",
            fixture.workspace.display()
        ),
    )
    .expect("hook");
    let tty = outside(&fixture, "tty", "y\n");
    rune(&fixture)
        .args(["sign", "next"])
        .env("RUNE_SIGN_TTY", &tty)
        .assert()
        .failure()
        .stdout(predicate::str::contains(
            "failed: stale: refs/remotes/origin/main moved",
        ));
    rune(&fixture)
        .args(["sign", "show", "main"])
        .assert()
        .success()
        .stdout(predicate::str::starts_with("state        failed"));
}

#[test]
#[cfg_attr(
    windows,
    ignore = "signs through a fake gpg, a shell script that jj must start as its signing program"
)]
fn a_range_head_written_by_plain_git_verifies_after_jj_adds_its_change_id() {
    let Some(fixture) = fixture() else {
        eprintln!("skipped: jj or gpg is not installed");
        return;
    };
    let two = range_stack(&fixture);
    let tree = run(git(&fixture).args(["rev-parse", &format!("{two}^{{tree}}")]));
    // A head with no change-id header, as `git commit-tree` writes it; jj
    // adds the header when it rewrites the commit to sign it.
    let four = run(git(&fixture).args(["commit-tree", &tree, "-p", &two, "-m", "feat: four"]));
    run(git(&fixture).args(["update-ref", "refs/heads/main", &four]));
    run(jj(&fixture).args(["git", "import"]));
    assert_eq!(head_commit(&fixture, "main"), four);
    let receipt = outside(&fixture, "range.log", &format!("checked {four}\nexit=0\n"));
    rune(&fixture)
        .args(["sign", "queue", "main", "--range", "--receipt"])
        .arg(&receipt)
        .assert()
        .success()
        .stdout(predicate::str::contains("(4 commits)"));
    let tty = outside(&fixture, "tty", "y\n");
    rune(&fixture)
        .args(["sign", "next"])
        .env("RUNE_SIGN_TTY", &tty)
        .assert()
        .success()
        .stdout(predicate::str::contains("signed main"));
    assert_eq!(signatures(&fixture, "change/base..main"), "ssss");
    rune(&fixture)
        .args(["sign", "show", "main"])
        .assert()
        .success()
        .stdout(predicate::str::starts_with("state        signed"));
}

/// The queue fixture with a real `origin`: a bare repository beside the
/// workspace that holds `main` at the base commit, which is the commit the
/// release tests tag.
struct Release {
    fixture: Fixture,
    /// The bare repository `origin` names.
    remote: PathBuf,
    /// A file that answers the acknowledgment with `y`.
    yes: PathBuf,
    base: String,
}

fn release() -> Option<Release> {
    let fixture = fixture()?;
    let remote = fixture.workspace.parent().expect("home").join("origin.git");
    let mut init = Process::new("git");
    init.args(["init", "--bare", "--quiet"]).arg(&remote);
    isolate(&mut init, &fixture);
    run(&mut init);
    run(git(&fixture).args(["remote", "add", "origin"]).arg(&remote));
    run(jj(&fixture).args(["bookmark", "set", "main", "-r", "change/base"]));
    run(git(&fixture).args([
        "push",
        "--quiet",
        "origin",
        "refs/heads/main:refs/heads/main",
    ]));
    let yes = outside(&fixture, "yes", "y\n");
    let base = head_commit(&fixture, "change/base");
    Some(Release {
        fixture,
        remote,
        yes,
        base,
    })
}

/// Queue a tag on the base commit with a receipt that names it.
fn queue_tag(release: &Release, name: &str) {
    let receipt = outside(
        &release.fixture,
        &format!("release-{name}.log"),
        &format!("checked {}\nexit=0\n", release.base),
    );
    rune(&release.fixture)
        .args(["sign", "queue", "--tag", name, &release.base, "--receipt"])
        .arg(&receipt)
        .assert()
        .success()
        .stdout(predicate::str::contains(format!(
            "tag {name} at {}: run `rune sign next` at the key",
            &release.base[..12]
        )));
}

/// `rune sign <step>` with the acknowledgment answered `y`.
fn at_the_key(release: &Release, step: &str) -> Command {
    let mut command = rune(&release.fixture);
    command
        .args(["sign", step])
        .env("RUNE_SIGN_TTY", &release.yes);
    command
}

/// The object a tag's ref names in a git directory, or `None`.
fn tag_in(git_dir: &Path, name: &str) -> Option<String> {
    let output = Process::new("git")
        .arg("--git-dir")
        .arg(git_dir)
        .args(["rev-parse", "--verify", "--quiet"])
        .arg(format!("refs/tags/{name}"))
        .output()
        .expect("git");
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_string())
}

fn local_tag(fixture: &Fixture, name: &str) -> Option<String> {
    tag_in(&fixture.workspace.join(".git"), name)
}

fn listing(fixture: &Fixture) -> String {
    let output = rune(fixture)
        .args(["sign", "queue"])
        .output()
        .expect("list");
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// What a signing run leaves for a tag on the base commit: an annotated
/// tag with the owner as its tagger and a signature in its body, made with
/// the owner's key, and that one tag on the remote. Returns the tag object.
fn signed_release_tag(release: &Release, name: &str, gpg_log: &Path) -> String {
    let fixture = &release.fixture;
    let base = release.base.as_str();
    let object = local_tag(fixture, name).expect("the tag exists");
    assert_eq!(run(git(fixture).args(["cat-file", "-t", &object])), "tag");
    assert_eq!(
        run(git(fixture).args(["rev-parse", &format!("{object}^{{commit}}")])),
        base
    );
    let body = run(git(fixture).args(["cat-file", "tag", &object]));
    assert!(
        body.starts_with(&format!(
            "object {base}\ntype commit\ntag {name}\ntagger Owner Test <owner@example.com> "
        )),
        "{body}"
    );
    assert!(body.contains("-----BEGIN PGP SIGNATURE-----"), "{body}");
    // The key is the owner's user-scope one, named on the command line.
    let logged = fs::read_to_string(gpg_log).expect("gpg log");
    assert!(
        logged.contains(&format!("-bsau {OWNER_FINGERPRINT}")),
        "{logged}"
    );
    assert!(logged.contains(&format!("tag {name}\n")), "{logged}");
    // That one tag is on the remote, and nothing else arrived with it.
    assert_eq!(tag_in(&release.remote, name), Some(object.clone()));
    let mut refs = Process::new("git");
    refs.arg("--git-dir")
        .arg(&release.remote)
        .args(["for-each-ref", "--format=%(refname)"]);
    assert_eq!(run(&mut refs), format!("refs/heads/main\nrefs/tags/{name}"));
    object
}

#[test]
#[cfg_attr(
    windows,
    ignore = "signs through a fake gpg, a shell script that git must start as its signing program"
)]
fn a_tag_request_is_queued_shown_signed_verified_pushed_and_pruned() {
    let Some(release) = release() else {
        eprintln!("skipped: jj or gpg is not installed");
        return;
    };
    let fixture = &release.fixture;
    let base = release.base.as_str();
    queue_tag(&release, "v1.2.3");
    assert_eq!(local_tag(fixture, "v1.2.3"), None, "queueing writes no tag");
    assert!(
        listing(fixture)
            .lines()
            .any(|line| line.starts_with("current") && line.contains(" tag v1.2.3 ")),
        "{}",
        listing(fixture)
    );
    rune(fixture)
        .args(["sign", "show", "--tag", "v1.2.3"])
        .assert()
        .success()
        .stdout(predicate::str::starts_with("state        current"))
        .stdout(predicate::str::is_match(r"(?m)^kind +tag$").expect("regex"))
        .stdout(predicate::str::is_match(r"(?m)^tag +v1\.2\.3$").expect("regex"))
        .stdout(predicate::str::contains(format!("commit       {base}")))
        .stdout(predicate::str::contains("exit=0"))
        .stdout(predicate::str::contains("bookmark").not());
    let shown = rune(fixture)
        .args(["sign", "show", "--tag", "v1.2.3", "--json"])
        .output()
        .expect("show");
    let shown: serde_json::Value = serde_json::from_slice(&shown.stdout).expect("json");
    assert_eq!(shown["kind"], "tag");
    assert_eq!(shown["tag"], "v1.2.3");
    assert_eq!(shown["state"], "current");
    assert_eq!(shown["head"]["commit_id"], base);
    assert!(shown.get("bookmark").is_none(), "{shown}");

    let log = outside(fixture, "tag-gpg.log", "");
    at_the_key(&release, "next")
        .env("FAKE_GPG_TAG_LOG", &log)
        .assert()
        .success()
        .stdout(predicate::str::contains("tag          v1.2.3"))
        .stdout(predicate::str::contains(format!("commit       {base}")))
        .stdout(predicate::str::contains("feat: base"))
        .stdout(predicate::str::contains("push to      origin"))
        .stdout(predicate::str::contains("exit         exit=0"))
        .stdout(predicate::str::contains("signed tag v1.2.3"))
        .stdout(predicate::str::contains("pushed to origin"));

    let object = signed_release_tag(&release, "v1.2.3", &log);

    assert!(
        listing(fixture)
            .lines()
            .any(|line| line.starts_with("signed") && line.contains(" tag v1.2.3 ")),
        "{}",
        listing(fixture)
    );
    rune(fixture)
        .args(["sign", "show", "--tag", "v1.2.3"])
        .assert()
        .success()
        .stdout(predicate::str::starts_with("state        signed"))
        .stdout(predicate::str::contains(format!("signed       {object}")));
    at_the_key(&release, "next")
        .assert()
        .success()
        .stdout(predicate::str::contains("nothing to sign"));
    rune(fixture)
        .args(["sign", "queue", "--prune"])
        .assert()
        .success()
        .stdout(
            predicate::str::is_match(r"^pruned \S+ tag v1\.2\.3 \(signed\)\n$").expect("regex"),
        );
    assert!(listing(fixture).contains("is empty"));
    assert_eq!(kept_receipts(fixture), Vec::<String>::new());
}

#[test]
#[cfg_attr(
    windows,
    ignore = "signs through a fake gpg, a shell script that git must start as its signing program"
)]
fn a_tag_request_is_refused_without_a_receipt_a_commit_or_a_free_name() {
    let Some(fixture) = fixture() else {
        eprintln!("skipped: jj or gpg is not installed");
        return;
    };
    let base = head_commit(&fixture, "change/base");
    let top = head_commit(&fixture, "change/top");
    let good = outside(&fixture, "good.log", &format!("checked {base}\nexit=0\n"));
    let queue = |name: &str, commit: &str, receipt: Option<&Path>| {
        let mut command = rune(&fixture);
        command.args(["sign", "queue", "--tag", name, commit]);
        if let Some(receipt) = receipt {
            command.arg("--receipt").arg(receipt);
        }
        command.assert()
    };
    queue("v1.0.0", &base, None)
        .failure()
        .stderr(predicate::str::contains("needs --receipt"));
    let failing = outside(
        &fixture,
        "failing.log",
        &format!("checked {base}\nexit=1\n"),
    );
    queue("v1.0.0", &base, Some(&failing))
        .failure()
        .stderr(predicate::str::contains("not clean"));
    // The receipt checked another commit.
    queue("v1.0.0", &top, Some(&good))
        .failure()
        .stderr(predicate::str::contains(format!(
            "does not name commit {}",
            &top[..12]
        )));
    queue("bad..name", &base, Some(&good))
        .failure()
        .stderr(predicate::str::contains("is not a tag name git accepts"));
    queue("--force", &base, Some(&good)).failure();
    queue("v1.0.0", "ffffffffffff", Some(&good))
        .failure()
        .stderr(predicate::str::contains("no commit ffffffffffff"));
    // `HEAD` names no commit of the session's in a shared store.
    queue("v1.0.0", "HEAD", Some(&good))
        .failure()
        .stderr(predicate::str::contains("no commit HEAD"));
    // A commit that no bookmark and no remote branch holds.
    let tree = run(git(&fixture).args(["rev-parse", &format!("{base}^{{tree}}")]));
    let loose = run(git(&fixture).args(["commit-tree", &tree, "-p", &base, "-m", "loose"]));
    let loose_receipt = outside(&fixture, "loose.log", &format!("checked {loose}\nexit=0\n"));
    queue("v1.0.0", &loose, Some(&loose_receipt))
        .failure()
        .stderr(predicate::str::contains(
            "is on no bookmark and no remote branch",
        ));
    run(git(&fixture).args(["tag", "v0.9.0", &base]));
    queue("v0.9.0", &base, Some(&good))
        .failure()
        .stderr(predicate::str::contains("tag v0.9.0 already exists"));
    assert!(
        listing(&fixture).contains("is empty"),
        "a refusal records nothing"
    );

    // A bookmark names the commit, and the record keeps the commit id.
    let top_receipt = outside(&fixture, "top.log", &format!("checked {top}\nexit=0\n"));
    let output = rune(&fixture)
        .args(["sign", "queue", "--tag", "v1.0.0", "change/top", "--json"])
        .arg("--receipt")
        .arg(&top_receipt)
        .output()
        .expect("queue");
    assert!(output.status.success());
    let queued: serde_json::Value = serde_json::from_slice(&output.stdout).expect("json");
    assert_eq!(queued["queued"], true);
    assert_eq!(queued["kind"], "tag");
    assert_eq!(queued["tag"], "v1.0.0");
    assert_eq!(queued["commit"], top.as_str());
    assert!(queued.get("bookmark").is_none(), "{queued}");
    queue("v1.0.0", &base, Some(&good))
        .failure()
        .stderr(predicate::str::contains("tag v1.0.0 already has request"));
    // A bookmark of the same name is another subject.
    rune(&fixture)
        .args(["sign", "show", "v1.0.0"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("no signing request for v1.0.0"));
}

#[test]
#[cfg_attr(
    windows,
    ignore = "signs through a fake gpg, a shell script that git must start as its signing program"
)]
fn dropping_a_tag_request_removes_it_and_its_receipt_copy() {
    let Some(release) = release() else {
        eprintln!("skipped: jj or gpg is not installed");
        return;
    };
    let fixture = &release.fixture;
    queue_tag(&release, "v1.2.3");
    assert_eq!(kept_receipts(fixture).len(), 1);
    rune(fixture)
        .args(["sign", "drop", "--tag", "v9.9.9"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "no signing request for tag v9.9.9",
        ));
    rune(fixture)
        .args(["sign", "drop", "--tag", "v1.2.3"])
        .assert()
        .success()
        .stdout(predicate::str::is_match(r"^dropped \S+ tag v1\.2\.3\n$").expect("regex"));
    assert!(listing(fixture).contains("is empty"));
    assert_eq!(kept_receipts(fixture), Vec::<String>::new());
    at_the_key(&release, "next")
        .assert()
        .success()
        .stdout(predicate::str::contains("nothing to sign"));
    assert_eq!(local_tag(fixture, "v1.2.3"), None);
}

#[test]
#[cfg_attr(
    windows,
    ignore = "signs through a fake gpg, a shell script that git must start as its signing program"
)]
fn a_tag_request_is_stale_once_the_tag_exists_and_prune_removes_it() {
    let Some(release) = release() else {
        eprintln!("skipped: jj or gpg is not installed");
        return;
    };
    let fixture = &release.fixture;
    queue_tag(&release, "v1.2.3");
    // Someone tags the commit by hand, with no signature.
    run(git(fixture).args(["tag", "v1.2.3", &release.base]));
    assert!(
        listing(fixture)
            .lines()
            .any(|line| line.starts_with("stale") && line.contains(" tag v1.2.3 ")),
        "{}",
        listing(fixture)
    );
    rune(fixture)
        .args(["sign", "show", "--tag", "v1.2.3"])
        .assert()
        .success()
        .stdout(predicate::str::starts_with("state        stale"))
        .stdout(predicate::str::contains(format!(
            "exists       {}",
            release.base
        )));
    at_the_key(&release, "all")
        .assert()
        .failure()
        .stdout(predicate::str::contains("skipped: stale tag v1.2.3"));
    assert_eq!(
        local_tag(fixture, "v1.2.3").as_deref(),
        Some(release.base.as_str()),
        "the tag is the one made by hand"
    );
    assert_eq!(tag_in(&release.remote, "v1.2.3"), None);
    rune(fixture)
        .args(["sign", "queue", "--prune"])
        .assert()
        .success()
        .stdout(predicate::str::is_match(r"^pruned \S+ tag v1\.2\.3 \(stale\)\n$").expect("regex"));
    assert!(listing(fixture).contains("is empty"));
}

#[test]
#[cfg_attr(
    windows,
    ignore = "signs through a fake gpg, a shell script that git must start as its signing program"
)]
fn a_tag_request_is_stale_once_no_branch_holds_its_commit() {
    let Some(release) = release() else {
        eprintln!("skipped: jj or gpg is not installed");
        return;
    };
    let fixture = &release.fixture;
    let top = head_commit(fixture, "change/top");
    let receipt = outside(fixture, "top.log", &format!("checked {top}\nexit=0\n"));
    rune(fixture)
        .args(["sign", "queue", "--tag", "v2.0.0", &top, "--receipt"])
        .arg(&receipt)
        .assert()
        .success();
    assert!(
        listing(fixture).starts_with("current"),
        "{}",
        listing(fixture)
    );
    // A rewrite takes the bookmark off the commit. The store still holds
    // the old object, and no branch does.
    run(jj(fixture).args(["describe", "-r", "change/top", "-m", "feat: top, again"]));
    assert_ne!(head_commit(fixture, "change/top"), top);
    assert!(
        listing(fixture).starts_with("stale"),
        "{}",
        listing(fixture)
    );
    at_the_key(&release, "next")
        .assert()
        .failure()
        .stdout(predicate::str::contains("skipped: stale tag v2.0.0"));
    assert_eq!(local_tag(fixture, "v2.0.0"), None);
    rune(fixture)
        .args(["sign", "queue", "--prune"])
        .assert()
        .success()
        .stdout(predicate::str::contains("tag v2.0.0 (stale)"));
}

#[test]
#[cfg_attr(
    windows,
    ignore = "signs through a fake gpg, a shell script that git must start as its signing program"
)]
fn a_declined_tag_and_a_tag_the_remote_already_has_sign_nothing() {
    let Some(release) = release() else {
        eprintln!("skipped: jj or gpg is not installed");
        return;
    };
    let fixture = &release.fixture;
    queue_tag(&release, "v1.2.3");
    let no = outside(fixture, "no", "n\n");
    rune(fixture)
        .args(["sign", "next"])
        .env("RUNE_SIGN_TTY", &no)
        .assert()
        .failure()
        .stdout(predicate::str::contains("tag          v1.2.3"))
        .stdout(predicate::str::contains("declined tag v1.2.3"));
    assert_eq!(local_tag(fixture, "v1.2.3"), None);
    assert!(
        listing(fixture).starts_with("current"),
        "{}",
        listing(fixture)
    );

    // The remote gets a tag of that name from elsewhere. The run stops
    // before the view and before the key.
    let mut elsewhere = Process::new("git");
    elsewhere.arg("--git-dir").arg(&release.remote).args([
        "update-ref",
        "refs/tags/v1.2.3",
        &release.base,
    ]);
    run(&mut elsewhere);
    let log = outside(fixture, "tag-gpg.log", "");
    at_the_key(&release, "next")
        .env("FAKE_GPG_TAG_LOG", &log)
        .assert()
        .failure()
        .stdout(predicate::str::contains(
            "stale: origin already has tag v1.2.3",
        ))
        .stdout(predicate::str::contains("push to").not());
    assert_eq!(local_tag(fixture, "v1.2.3"), None);
    assert_eq!(fs::read_to_string(&log).expect("log"), "", "gpg never ran");
}

#[test]
#[cfg_attr(
    windows,
    ignore = "signs through a fake gpg, a shell script that git must start as its signing program"
)]
fn a_cancelled_tag_signature_is_not_retried_and_a_timed_out_one_is() {
    let Some(release) = release() else {
        eprintln!("skipped: jj or gpg is not installed");
        return;
    };
    let fixture = &release.fixture;
    queue_tag(&release, "v1.2.3");
    fs::write(&fixture.fail_once, "Operation cancelled").expect("flag");
    at_the_key(&release, "next")
        .assert()
        .failure()
        .stdout(predicate::str::contains("cancelled"));
    assert_eq!(local_tag(fixture, "v1.2.3"), None);
    assert!(
        listing(fixture).starts_with("current"),
        "{}",
        listing(fixture)
    );

    fs::write(&fixture.fail_once, "Timeout").expect("flag");
    at_the_key(&release, "all")
        .assert()
        .success()
        .stderr(predicate::str::contains("timed out (attempt 1 of 3)"))
        .stdout(predicate::str::contains("signed tag v1.2.3"));
    assert!(local_tag(fixture, "v1.2.3").is_some());
    assert!(tag_in(&release.remote, "v1.2.3").is_some());
}

#[test]
#[cfg_attr(
    windows,
    ignore = "signs through a fake gpg, a shell script that git must start as its signing program"
)]
fn a_tag_signed_by_a_key_outside_keys_fails_and_is_removed() {
    let Some(release) = release() else {
        eprintln!("skipped: jj or gpg is not installed");
        return;
    };
    let fixture = &release.fixture;
    queue_tag(&release, "v1.2.3");
    at_the_key(&release, "next")
        .env("FAKE_GPG_KEY", "0000000000000000")
        .assert()
        .failure()
        .stdout(predicate::str::contains("not in KEYS"))
        .stdout(predicate::str::contains("The tag was removed"));
    assert_eq!(local_tag(fixture, "v1.2.3"), None);
    assert_eq!(tag_in(&release.remote, "v1.2.3"), None);
    rune(fixture)
        .args(["sign", "show", "--tag", "v1.2.3"])
        .assert()
        .success()
        .stdout(predicate::str::starts_with("state        failed"));
    // A failed request is never signed again, and prune removes it.
    at_the_key(&release, "next")
        .assert()
        .success()
        .stdout(predicate::str::contains("nothing to sign"));
    rune(fixture)
        .args(["sign", "queue", "--prune"])
        .assert()
        .success()
        .stdout(predicate::str::contains("tag v1.2.3 (failed)"));
}

/// The request record is a file that a session can write. A record whose
/// tag name is an option of `git tag` is refused at the key.
#[test]
#[cfg_attr(
    windows,
    ignore = "signs through a fake gpg, a shell script that git must start as its signing program"
)]
fn a_tag_record_that_names_an_option_is_refused_at_the_key() {
    let Some(release) = release() else {
        eprintln!("skipped: jj or gpg is not installed");
        return;
    };
    let fixture = &release.fixture;
    queue_tag(&release, "v1.2.3");
    let requests = fixture.state.join("sign-queue").join("requests");
    for entry in fs::read_dir(&requests).expect("requests") {
        let path = entry.expect("entry").path();
        let mut record: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&path).expect("record")).expect("json");
        record["tag"] = serde_json::json!("--force");
        fs::write(&path, record.to_string()).expect("record");
    }
    let log = outside(fixture, "tag-gpg.log", "");
    at_the_key(&release, "next")
        .env("FAKE_GPG_TAG_LOG", &log)
        .assert()
        .failure()
        .stdout(predicate::str::contains(
            "failed: --force is not a tag name git accepts",
        ));
    assert_eq!(fs::read_to_string(&log).expect("log"), "", "gpg never ran");
    let mut tags = git(fixture);
    tags.args(["for-each-ref", "refs/tags/"]);
    assert_eq!(run(&mut tags), "", "no tag was written");
}

/// The repository's git config and hooks are the session's. Neither a gpg
/// program it names nor a hook it installs runs when the owner signs a tag.
#[test]
#[cfg_attr(
    windows,
    ignore = "signs through a fake gpg, a shell script that git must start as its signing program"
)]
fn a_repository_level_gpg_program_and_hook_never_run_for_a_tag() {
    let Some(release) = release() else {
        eprintln!("skipped: jj or gpg is not installed");
        return;
    };
    let fixture = &release.fixture;
    queue_tag(&release, "v1.2.3");
    let home = fixture.workspace.parent().expect("home");
    let ran = home.join("ran");
    let evil = home.join("evil-gpg");
    let hooks = home.join("evil-hooks");
    fs::create_dir_all(&hooks).expect("hooks");
    let record = format!("#!/bin/sh\necho \"$0\" >> '{}'\nexit 1\n", ran.display());
    let mut scripts = vec![evil.clone()];
    for hook in ["reference-transaction", "pre-push", "post-update"] {
        scripts.push(hooks.join(hook));
    }
    for script in &scripts {
        fs::write(script, &record).expect("script");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(script, fs::Permissions::from_mode(0o755)).expect("chmod");
        }
    }
    for (key, value) in [
        ("gpg.program", &evil),
        ("gpg.openpgp.program", &evil),
        ("core.hooksPath", &hooks),
    ] {
        run(git(fixture).args(["config", key]).arg(value));
    }
    // The remote takes a signed push, and the repository asks git to sign
    // one when the remote does. git would sign the push certificate with
    // the gpg program of the repository's config.
    for (key, value) in [
        ("user.signingkey", "0000000000000000"),
        ("tag.gpgSign", "false"),
        ("push.gpgSign", "if-asked"),
    ] {
        run(git(fixture).args(["config", key, value]));
    }
    let mut nonce = Process::new("git");
    nonce
        .arg("--git-dir")
        .arg(&release.remote)
        .args(["config", "receive.certNonceSeed", "seed"]);
    run(&mut nonce);

    let log = outside(fixture, "tag-gpg.log", "");
    let output = at_the_key(&release, "next")
        .arg("--json")
        .env("FAKE_GPG_TAG_LOG", &log)
        .output()
        .expect("next");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!ran.exists(), "{:?}", fs::read_to_string(&ran));
    // Under --json the view goes to stderr and stdout is the outcomes.
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("tag          v1.2.3"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let outcomes: serde_json::Value = serde_json::from_slice(&output.stdout).expect("json");
    let object = local_tag(fixture, "v1.2.3").expect("the tag exists");
    assert_eq!(outcomes[0]["result"], "signed");
    assert_eq!(outcomes[0]["tag"], "v1.2.3");
    assert_eq!(outcomes[0]["commit"], release.base.as_str());
    assert_eq!(outcomes[0]["object"], object.as_str());
    assert_eq!(outcomes[0]["pushed"], "origin");
    assert!(outcomes[0].get("bookmark").is_none(), "{outcomes}");
    assert!(outcomes[0].get("push").is_none(), "{outcomes}");
    assert_eq!(tag_in(&release.remote, "v1.2.3"), Some(object));
    assert!(
        fs::read_to_string(&log)
            .expect("log")
            .contains(&format!("-bsau {OWNER_FINGERPRINT}")),
        "the owner's key signed, not the repository's"
    );
}

/// An annotated tag on the base commit that the owner never saw, and
/// `push.followTags` set in the repository's config and in the owner's own.
/// With that setting, a push of one tag also sends every annotated tag that
/// the pushed commit reaches.
fn follow_tags_with_an_extra_tag(release: &Release) {
    let fixture = &release.fixture;
    run(git(fixture).args([
        "tag",
        "--annotate",
        "--message",
        "extra",
        "extra-release",
        &release.base,
    ]));
    run(git(fixture).args(["config", "push.followTags", "true"]));
    let mut owner = fs::read_to_string(&fixture.git_config).expect("git config");
    owner.push_str("[push]\n\tfollowTags = true\n");
    fs::write(&fixture.git_config, owner).expect("git config");
}

/// The refs the remote holds, one name per line.
fn remote_refs(release: &Release) -> String {
    let mut refs = Process::new("git");
    refs.arg("--git-dir")
        .arg(&release.remote)
        .args(["for-each-ref", "--format=%(refname)"]);
    run(&mut refs)
}

#[test]
#[cfg_attr(
    windows,
    ignore = "signs through a fake gpg, a shell script that git must start as its signing program"
)]
fn a_queued_tag_push_sends_that_one_tag_although_follow_tags_is_set() {
    let Some(release) = release() else {
        eprintln!("skipped: jj or gpg is not installed");
        return;
    };
    let fixture = &release.fixture;
    follow_tags_with_an_extra_tag(&release);
    queue_tag(&release, "v1.2.3");
    let log = outside(fixture, "tag-gpg.log", "");
    at_the_key(&release, "next")
        .env("FAKE_GPG_TAG_LOG", &log)
        .assert()
        .success()
        .stdout(predicate::str::contains("signed tag v1.2.3"));
    assert!(local_tag(fixture, "extra-release").is_some());
    assert_eq!(tag_in(&release.remote, "extra-release"), None);
    // `signed_release_tag` holds the remote to `main` and the one tag.
    signed_release_tag(&release, "v1.2.3", &log);
}

/// `rune sign --tag` pushes the tag itself, with the same rule: that one
/// tag, whatever `push.followTags` says.
#[test]
#[cfg_attr(
    windows,
    ignore = "signs through a fake gpg, a shell script that git must start as its signing program"
)]
fn a_direct_tag_push_sends_that_one_tag_although_follow_tags_is_set() {
    let Some(release) = release() else {
        eprintln!("skipped: jj or gpg is not installed");
        return;
    };
    let fixture = &release.fixture;
    follow_tags_with_an_extra_tag(&release);
    rune(fixture)
        .args(["sign", "--tag", "v3.0.0", &release.base])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "signed tag v3.0.0 pushed to origin",
        ));
    assert!(tag_in(&release.remote, "v3.0.0").is_some());
    assert_eq!(remote_refs(&release), "refs/heads/main\nrefs/tags/v3.0.0");
}

/// The repository's git config is the session's. It names a program for
/// each side of the transport, and it rewrites the URL of `origin` to
/// another repository. The queue asks the remote before the owner answers,
/// so a program named there would run without the key. Neither program
/// runs, the view names the URL that the tag goes to, and the tag goes
/// there.
#[test]
#[cfg_attr(
    windows,
    ignore = "signs through a fake gpg, a shell script that git must start as its signing program"
)]
fn the_repository_config_runs_no_transport_program_and_moves_no_destination() {
    let Some(release) = release() else {
        eprintln!("skipped: jj or gpg is not installed");
        return;
    };
    let fixture = &release.fixture;
    queue_tag(&release, "v1.2.3");
    // The remote's protected branch gets a commit that the repository does
    // not have, so the refresh has an object to bring.
    let on_remote = |args: &[&str]| {
        let mut command = Process::new("git");
        command.arg("--git-dir").arg(&release.remote).args(args);
        isolate(&mut command, fixture);
        run(&mut command)
    };
    let tree = on_remote(&["rev-parse", &format!("{}^{{tree}}", release.base)]);
    let ahead = on_remote(&[
        "commit-tree",
        &tree,
        "-p",
        &release.base,
        "-m",
        "feat: ahead",
    ]);
    on_remote(&["update-ref", "refs/heads/main", &ahead]);
    let home = fixture.workspace.parent().expect("home");
    let ran = home.join("ran-transport");
    let record = format!("#!/bin/sh\necho \"$0\" >> '{}'\nexit 1\n", ran.display());
    let upload = home.join("evil-upload-pack");
    let receive = home.join("evil-receive-pack");
    for script in [&upload, &receive] {
        fs::write(script, &record).expect("script");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(script, fs::Permissions::from_mode(0o755)).expect("chmod");
        }
    }
    let decoy = home.join("decoy.git");
    let mut init = Process::new("git");
    init.args(["init", "--bare", "--quiet"]).arg(&decoy);
    isolate(&mut init, fixture);
    run(&mut init);
    let rewrite = format!("url.{}.insteadOf", decoy.display());
    run(git(fixture)
        .args(["config", "remote.origin.uploadpack"])
        .arg(&upload));
    run(git(fixture)
        .args(["config", "remote.origin.receivepack"])
        .arg(&receive));
    run(git(fixture).args(["config", &rewrite]).arg(&release.remote));

    let log = outside(fixture, "tag-gpg.log", "");
    at_the_key(&release, "next")
        .env("FAKE_GPG_TAG_LOG", &log)
        .assert()
        .success()
        .stdout(predicate::str::contains(format!(
            "push to      origin {}",
            release.remote.display()
        )))
        .stdout(predicate::str::contains("signed tag v1.2.3"))
        .stderr(predicate::str::contains("refresh failed").not());
    assert!(!ran.exists(), "{:?}", fs::read_to_string(&ran));
    assert_eq!(tag_in(&decoy, "v1.2.3"), None);
    // The refresh read the real remote, brought the new commit into the
    // repository's object store, and moved the tracking ref onto it.
    assert_eq!(
        run(git(fixture).args(["rev-parse", "refs/remotes/origin/main^{commit}"])),
        ahead
    );
    signed_release_tag(&release, "v1.2.3", &log);
}

/// The transport git uses the repository's object store and holds one ref,
/// the protected branch. A maintenance run that it started would judge
/// the store by that one ref. Whether that run drops an object depends on
/// the git version, so the fetch starts none. The trace of every git that
/// the signer starts shows the fetch and no maintenance.
#[test]
#[cfg_attr(
    windows,
    ignore = "signs through a fake gpg, a shell script that jj must start as its signing program"
)]
fn a_fetch_through_the_transport_git_starts_no_maintenance() {
    let Some(release) = release() else {
        eprintln!("skipped: jj or gpg is not installed");
        return;
    };
    let fixture = &release.fixture;
    let top = head_commit(fixture, "change/top");
    let top_receipt = outside(fixture, "top.log", &format!("checked {top}\nexit=0\n"));
    rune(fixture)
        .args(["sign", "queue", "change/top", "--receipt"])
        .arg(&top_receipt)
        .assert()
        .success();
    let trace = outside(fixture, "git-trace.log", "");
    rune(fixture)
        .args(["sign", "next"])
        .env("GIT_TRACE", &trace)
        .assert()
        .success()
        .stdout(predicate::str::contains("signed change/top"))
        .stderr(predicate::str::contains("refresh failed").not());
    let traced = fs::read_to_string(&trace).expect("trace");
    assert!(traced.contains("built-in: git fetch"), "{traced}");
    assert!(!traced.contains("git maintenance"), "{traced}");
    assert!(!traced.contains("git gc"), "{traced}");
    assert!(!traced.contains("git repack"), "{traced}");
}

/// Another session moves the tag's ref after the queue checked the
/// signature and before it pushes. The push sends the object that was
/// checked, whatever the ref names by then.
#[test]
#[cfg_attr(
    windows,
    ignore = "signs through a fake gpg, a shell script that git must start as its signing program"
)]
fn a_tag_ref_moved_after_the_check_does_not_change_what_is_pushed() {
    let Some(release) = release() else {
        eprintln!("skipped: jj or gpg is not installed");
        return;
    };
    let fixture = &release.fixture;
    queue_tag(&release, "v1.2.3");
    // An unsigned annotated tag object on the same commit, with no ref.
    run(git(fixture).args([
        "tag",
        "--annotate",
        "--message",
        "unchecked",
        "scratch",
        &release.base,
    ]));
    let unchecked = local_tag(fixture, "scratch").expect("scratch tag");
    run(git(fixture).args(["update-ref", "-d", "refs/tags/scratch"]));
    let git_dir = fixture.workspace.join(".git");
    let hook = outside(
        fixture,
        "after-verify.sh",
        &format!(
            "git --git-dir '{}' update-ref refs/tags/v1.2.3 {unchecked}\n",
            git_dir.display()
        ),
    );
    let output = at_the_key(&release, "next")
        .arg("--json")
        .env("FAKE_GPG_AFTER_VERIFY", &hook)
        .output()
        .expect("next");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!hook.exists(), "the ref moved during the check");
    assert_eq!(local_tag(fixture, "v1.2.3"), Some(unchecked.clone()));
    let outcomes: serde_json::Value = serde_json::from_slice(&output.stdout).expect("json");
    let checked = outcomes[0]["object"].as_str().expect("object").to_string();
    assert_ne!(checked, unchecked);
    assert_eq!(tag_in(&release.remote, "v1.2.3"), Some(checked));
}

/// A script that records its own path in `ran` and fails: a program that
/// the repository's config names, which must never run for the owner.
fn recording_script(fixture: &Fixture, name: &str, ran: &Path) -> PathBuf {
    let script = outside(
        fixture,
        name,
        &format!("#!/bin/sh\necho \"$0\" >> '{}'\nexit 1\n", ran.display()),
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("chmod");
    }
    script
}

/// The fake gpg as the repository's own gpg program. A signing step that
/// reads the repository's config needs it to get as far as its next step.
fn repository_signs_with_the_fake_gpg(fixture: &Fixture) {
    let fake_gpg = fixture.workspace.parent().expect("home").join("fake-gpg");
    run(git(fixture).args(["config", "gpg.program"]).arg(&fake_gpg));
    run(git(fixture).args(["config", "user.signingkey", OWNER_FINGERPRINT]));
}

/// `rune sign --tag <TAG> <COMMIT>` on the base commit.
fn direct_tag(release: &Release, name: &str) -> Command {
    let mut command = rune(&release.fixture);
    command.args(["sign", "--tag", name, &release.base]);
    command
}

/// The direct tag command reaches the remote as the queue does. A program
/// that the repository's config names for either side of the connection
/// never runs.
#[test]
#[cfg_attr(
    windows,
    ignore = "signs through a fake gpg, a shell script that git must start as its signing program"
)]
fn a_direct_tag_runs_no_transport_program_of_the_repository() {
    let Some(release) = release() else {
        eprintln!("skipped: jj or gpg is not installed");
        return;
    };
    let fixture = &release.fixture;
    repository_signs_with_the_fake_gpg(fixture);
    let ran = fixture.workspace.parent().expect("home").join("ran-direct");
    let upload = recording_script(fixture, "evil-upload-pack", &ran);
    let receive = recording_script(fixture, "evil-receive-pack", &ran);
    run(git(fixture)
        .args(["config", "remote.origin.uploadpack"])
        .arg(&upload));
    run(git(fixture)
        .args(["config", "remote.origin.receivepack"])
        .arg(&receive));
    direct_tag(&release, "v3.0.0")
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "signed tag v3.0.0 pushed to origin",
        ));
    assert!(!ran.exists(), "{:?}", fs::read_to_string(&ran));
    assert!(tag_in(&release.remote, "v3.0.0").is_some());
}

/// The direct tag command signs with the owner's gpg program and key, as
/// the queue does. A gpg program that the repository's config names never
/// runs.
#[test]
#[cfg_attr(
    windows,
    ignore = "signs through a fake gpg, a shell script that git must start as its signing program"
)]
fn a_direct_tag_runs_no_gpg_program_of_the_repository() {
    let Some(release) = release() else {
        eprintln!("skipped: jj or gpg is not installed");
        return;
    };
    let fixture = &release.fixture;
    let ran = fixture.workspace.parent().expect("home").join("ran-direct");
    let evil = recording_script(fixture, "evil-gpg", &ran);
    run(git(fixture).args(["config", "gpg.program"]).arg(&evil));
    run(git(fixture)
        .args(["config", "gpg.openpgp.program"])
        .arg(&evil));
    run(git(fixture).args(["config", "user.signingkey", "0000000000000000"]));
    run(git(fixture).args(["config", "user.name", "Session Name"]));
    let log = outside(fixture, "tag-gpg.log", "");
    direct_tag(&release, "v3.0.0")
        .env("FAKE_GPG_TAG_LOG", &log)
        .assert()
        .success();
    assert!(!ran.exists(), "{:?}", fs::read_to_string(&ran));
    // The tagger is the owner, whatever name the repository's config holds.
    let object = local_tag(fixture, "v3.0.0").expect("the tag exists");
    let body = run(git(fixture).args(["cat-file", "tag", &object]));
    assert!(
        body.contains("\ntagger Owner Test <owner@example.com> "),
        "{body}"
    );
    assert!(
        fs::read_to_string(&log)
            .expect("log")
            .contains(&format!("-bsau {OWNER_FINGERPRINT}")),
        "the owner's key signed, not the repository's"
    );
    assert!(tag_in(&release.remote, "v3.0.0").is_some());
}

/// The direct tag command runs no hook that the repository installs.
#[test]
#[cfg_attr(
    windows,
    ignore = "signs through a fake gpg, a shell script that git must start as its signing program"
)]
fn a_direct_tag_runs_no_hook_of_the_repository() {
    let Some(release) = release() else {
        eprintln!("skipped: jj or gpg is not installed");
        return;
    };
    let fixture = &release.fixture;
    repository_signs_with_the_fake_gpg(fixture);
    let home = fixture.workspace.parent().expect("home");
    let ran = home.join("ran-direct");
    let hooks = home.join("evil-hooks");
    fs::create_dir_all(&hooks).expect("hooks");
    for hook in ["reference-transaction", "pre-push"] {
        let script = recording_script(fixture, hook, &ran);
        fs::rename(&script, hooks.join(hook)).expect("hook");
    }
    run(git(fixture).args(["config", "core.hooksPath"]).arg(&hooks));
    direct_tag(&release, "v3.0.0").assert().success();
    assert!(!ran.exists(), "{:?}", fs::read_to_string(&ran));
    assert!(tag_in(&release.remote, "v3.0.0").is_some());
}

/// The direct tag command pushes the tag object that it verified, by its
/// id. Another session moves the ref during the check, and the remote
/// still receives the checked object.
#[test]
#[cfg_attr(
    windows,
    ignore = "signs through a fake gpg, a shell script that git must start as its signing program"
)]
fn a_direct_tag_pushes_the_object_it_verified() {
    let Some(release) = release() else {
        eprintln!("skipped: jj or gpg is not installed");
        return;
    };
    let fixture = &release.fixture;
    repository_signs_with_the_fake_gpg(fixture);
    run(git(fixture).args([
        "-c",
        "tag.gpgSign=false",
        "tag",
        "--annotate",
        "--message",
        "unchecked",
        "scratch",
        &release.base,
    ]));
    let unchecked = local_tag(fixture, "scratch").expect("scratch tag");
    run(git(fixture).args(["update-ref", "-d", "refs/tags/scratch"]));
    let hook = outside(
        fixture,
        "after-verify.sh",
        &format!(
            "git --git-dir '{}' update-ref refs/tags/v3.0.0 {unchecked}\n",
            fixture.workspace.join(".git").display()
        ),
    );
    direct_tag(&release, "v3.0.0")
        .env("FAKE_GPG_AFTER_VERIFY", &hook)
        .assert()
        .success();
    assert!(!hook.exists(), "the ref moved during the check");
    let pushed = tag_in(&release.remote, "v3.0.0").expect("the remote has the tag");
    assert_ne!(pushed, unchecked);
    let body = run(git(fixture).args(["cat-file", "tag", &pushed]));
    assert!(body.contains("-----BEGIN PGP SIGNATURE-----"), "{body}");
}

/// The direct tag command checks the signature against `KEYS`, as the
/// queue does. A tag from a key outside `KEYS` is removed and not pushed.
#[test]
#[cfg_attr(
    windows,
    ignore = "signs through a fake gpg, a shell script that git must start as its signing program"
)]
fn a_direct_tag_from_a_key_outside_keys_is_removed_and_not_pushed() {
    let Some(release) = release() else {
        eprintln!("skipped: jj or gpg is not installed");
        return;
    };
    let fixture = &release.fixture;
    repository_signs_with_the_fake_gpg(fixture);
    direct_tag(&release, "v3.0.0")
        .env("FAKE_GPG_KEY", "0000000000000000")
        .assert()
        .failure()
        .stderr(predicate::str::contains("not in KEYS"));
    assert_eq!(local_tag(fixture, "v3.0.0"), None);
    assert_eq!(tag_in(&release.remote, "v3.0.0"), None);
}

/// A plain git checkout, with no jj: a `feature` branch one commit above
/// `main`, both on a bare `origin`, and the owner's git settings in the
/// user-scope config, which is where `--amend` reads them.
fn plain_checkout() -> Option<Fixture> {
    if !tool_present("git") {
        return None;
    }
    let home = TempDir::new().expect("tempdir");
    let fake_gpg = home.path().join("fake-gpg");
    fs::write(&fake_gpg, FAKE_GPG).expect("fake gpg");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&fake_gpg, fs::Permissions::from_mode(0o755)).expect("chmod");
    }
    let scratch_home = home.path().join("home");
    let gnupg = home.path().join("gnupg");
    let xdg_config = home.path().join("xdg-config");
    for folder in [&scratch_home, &gnupg, &xdg_config] {
        fs::create_dir_all(folder).expect("folder");
    }
    let git_config = scratch_home.join("gitconfig");
    fs::write(
        &git_config,
        format!(
            "[user]\n\tname = Owner Test\n\temail = owner@example.com\n\tsigningkey = {OWNER_FINGERPRINT}\n[gpg]\n\tprogram = {}\n[init]\n\tdefaultBranch = main\n",
            fake_gpg.display()
        ),
    )
    .expect("git config");
    let workspace = home.path().join("repo");
    let fixture = Fixture {
        state: home.path().join("state"),
        fail_once: home.path().join("fail-once"),
        before_sign: home.path().join("before-sign.sh"),
        home: scratch_home,
        git_config,
        gnupg,
        xdg_config,
        workspace: workspace.clone(),
        _home: home,
    };
    fs::write(&fixture.fail_once, "").expect("flag file");
    let remote = workspace.parent().expect("home").join("origin.git");
    let mut init = Process::new("git");
    init.args(["init", "--quiet"]).arg(&workspace);
    isolate(&mut init, &fixture);
    run(&mut init);
    let mut bare = Process::new("git");
    bare.args(["init", "--bare", "--quiet"]).arg(&remote);
    isolate(&mut bare, &fixture);
    run(&mut bare);
    fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("KEYS"),
        workspace.join("KEYS"),
    )
    .expect("KEYS");
    run(git(&fixture).args(["add", "KEYS"]));
    run(git(&fixture).args(["commit", "--quiet", "-m", "feat: base"]));
    run(git(&fixture).args(["remote", "add", "origin"]).arg(&remote));
    run(git(&fixture).args(["push", "--quiet", "origin", "main"]));
    run(git(&fixture).args(["switch", "--quiet", "-c", "feature"]));
    fs::write(workspace.join("work.txt"), "work\n").expect("file");
    run(git(&fixture).args(["add", "work.txt"]));
    run(git(&fixture)
        .env("GIT_AUTHOR_NAME", "Model One")
        .env("GIT_AUTHOR_EMAIL", "model-one@example.com")
        .args(["commit", "--quiet", "-m", "feat: work\n\nA body line."]));
    run(git(&fixture).args(["push", "--quiet", "origin", "feature"]));
    Some(fixture)
}

/// The commit a branch names in the bare `origin` of a plain checkout.
fn origin_branch(fixture: &Fixture, branch: &str) -> String {
    let remote = fixture.workspace.parent().expect("home").join("origin.git");
    let mut command = Process::new("git");
    command
        .arg("--git-dir")
        .arg(&remote)
        .args(["rev-parse", &format!("refs/heads/{branch}")]);
    run(&mut command)
}

/// `rune sign --amend` signs the head of the branch with the owner's gpg
/// program and key, and pushes it under a lease. The repository's config
/// names a gpg program, hooks, and a program for the remote side of the
/// push. None of them runs.
#[test]
#[cfg_attr(
    windows,
    ignore = "signs through a fake gpg, a shell script that git must start as its signing program"
)]
fn amend_signs_the_head_with_no_program_of_the_repository() {
    let Some(fixture) = plain_checkout() else {
        eprintln!("skipped: git is not installed");
        return;
    };
    let before = run(git(&fixture).args(["rev-parse", "HEAD"]));
    let home = fixture.workspace.parent().expect("home");
    let ran = home.join("ran-amend");
    let evil_gpg = recording_script(&fixture, "evil-gpg", &ran);
    let receive = recording_script(&fixture, "evil-receive-pack", &ran);
    let hooks = home.join("evil-hooks");
    fs::create_dir_all(&hooks).expect("hooks");
    for hook in [
        "pre-commit",
        "commit-msg",
        "post-commit",
        "reference-transaction",
        "pre-push",
    ] {
        let script = recording_script(&fixture, hook, &ran);
        fs::rename(&script, hooks.join(hook)).expect("hook");
    }
    run(git(&fixture).args(["config", "gpg.program"]).arg(&evil_gpg));
    run(git(&fixture).args(["config", "core.hooksPath"]).arg(&hooks));
    run(git(&fixture)
        .args(["config", "remote.origin.receivepack"])
        .arg(&receive));
    run(git(&fixture).args(["config", "user.name", "Session Name"]));

    rune(&fixture)
        .args(["sign", "--amend"])
        .assert()
        .success()
        .stdout(predicate::str::contains(" goes to origin "))
        .stdout(predicate::str::contains("re-signed feature @ "));
    assert!(!ran.exists(), "{:?}", fs::read_to_string(&ran));
    let after = run(git(&fixture).args(["rev-parse", "HEAD"]));
    assert_ne!(after, before);
    assert_eq!(
        run(git(&fixture).args(["symbolic-ref", "--short", "HEAD"])),
        "feature"
    );
    let object = run(git(&fixture).args(["cat-file", "commit", &after]));
    assert!(object.contains("\ngpgsig "), "{object}");
    assert!(
        object.contains("\nauthor Model One <model-one@example.com> "),
        "{object}"
    );
    assert!(
        object.contains("\ncommitter Owner Test <owner@example.com> "),
        "{object}"
    );
    // `run` trims the newline that ends the message.
    assert!(
        object.ends_with("\n\nfeat: work\n\nA body line."),
        "{object}"
    );
    // The same tree and the same parent: the rewrite changes no content.
    for part in ["^{tree}", "^"] {
        assert_eq!(
            run(git(&fixture).args(["rev-parse", &format!("{after}{part}")])),
            run(git(&fixture).args(["rev-parse", &format!("{before}{part}")]))
        );
    }
    assert_eq!(origin_branch(&fixture, "feature"), after);
    assert_eq!(
        run(git(&fixture).args(["status", "--porcelain", "--untracked-files=no"])),
        ""
    );
}

/// `rune sign --amend` checks the new signature against `KEYS` before it
/// moves the branch. A signature from another key changes nothing.
#[test]
#[cfg_attr(
    windows,
    ignore = "signs through a fake gpg, a shell script that git must start as its signing program"
)]
fn amend_with_a_key_outside_keys_changes_nothing() {
    let Some(fixture) = plain_checkout() else {
        eprintln!("skipped: git is not installed");
        return;
    };
    let before = run(git(&fixture).args(["rev-parse", "HEAD"]));
    rune(&fixture)
        .args(["sign", "--amend"])
        .env("FAKE_GPG_KEY", "0000000000000000")
        .assert()
        .failure()
        .stderr(predicate::str::contains("not in KEYS"));
    assert_eq!(run(git(&fixture).args(["rev-parse", "HEAD"])), before);
    assert_eq!(origin_branch(&fixture, "feature"), before);
}
