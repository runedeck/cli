mod support;
use assert_cmd::Command;
use predicates::prelude::*;

fn rune(home: &std::path::Path) -> Command {
    let mut command = support::rune();
    command
        .env("HOME", home)
        .env("CLIPROXY_API_KEY", "test-token");
    command
}

#[cfg(unix)]
fn executable_provider(home: &std::path::Path, name: &str, source: &str) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;

    let provider = home.join(name);
    std::fs::write(&provider, source).expect("provider");
    let mut permissions = std::fs::metadata(&provider)
        .expect("provider metadata")
        .permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&provider, permissions).expect("provider permissions");
    provider
}

#[test]
fn fresh_install_runs_sol_profile_through_claude() {
    let home = tempfile::tempdir().expect("home");
    let repository = tempfile::tempdir().expect("repository");

    rune(home.path())
        .args([
            "run",
            "sol@claude",
            "Review this repository",
            "--repo",
            repository.path().to_str().expect("repository path"),
            "--dry-run",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("tool: claude"))
        .stdout(predicate::str::contains("model_id: gpt-5.6-sol"))
        .stdout(predicate::str::contains(
            "ANTHROPIC_BASE_URL=http://127.0.0.1:8317",
        ))
        .stdout(predicate::str::contains("ANTHROPIC_AUTH_TOKEN=<redacted>"));
}

#[test]
fn fresh_install_runs_grok_profile_through_claude() {
    let home = tempfile::tempdir().expect("home");
    let repository = tempfile::tempdir().expect("repository");

    rune(home.path())
        .args([
            "run",
            "grok@claude",
            "Review this repository",
            "--repo",
            repository.path().to_str().expect("repository path"),
            "--dry-run",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("tool: claude"))
        .stdout(predicate::str::contains("model_id: grok-4.6"))
        .stdout(predicate::str::contains("model_context: 500000"))
        .stdout(predicate::str::contains(
            "ANTHROPIC_SMALL_FAST_MODEL=grok-composer-2.5-fast",
        ))
        .stdout(predicate::str::contains("timeout: none"));
}

#[test]
fn dry_run_reports_binary_and_model_overrides() {
    let home = tempfile::tempdir().expect("home");
    let repository = tempfile::tempdir().expect("repository");
    let binary = home.path().join("custom-claude");

    rune(home.path())
        .args([
            "run",
            "sol@claude",
            "Review this repository",
            "--repo",
            repository.path().to_str().expect("repository path"),
            "--dry-run",
            "--binary",
            binary.to_str().expect("binary path"),
            "--model",
            "custom-model",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains(format!(
            "argv: {}",
            binary.display()
        )))
        .stdout(predicate::str::contains("model_id: custom-model"))
        .stdout(predicate::str::contains("model_source: argument"))
        .stdout(predicate::str::contains("model_id: gpt-5.6-sol").not());
}

#[cfg(unix)]
#[test]
fn json_reports_requested_and_resolved_routes() {
    let home = tempfile::tempdir().expect("home");
    let repository = tempfile::tempdir().expect("repository");
    let provider = executable_provider(
        home.path(),
        "fake-claude",
        "#!/bin/sh\nprintf '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"provider reply\"}\\n'\n",
    );

    let output = rune(home.path())
        .args([
            "--json",
            "run",
            "sol@claude",
            "Review this repository",
            "--repo",
            repository.path().to_str().expect("repository path"),
            "--binary",
            provider.to_str().expect("provider path"),
        ])
        .output()
        .expect("run output");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).expect("run JSON");
    assert_eq!(result["requested_route"], "sol@claude");
    assert_eq!(result["requested_provider"], "sol@claude");
    assert_eq!(result["resolved_route"], "claude");
    assert!(
        result.get("hint").is_none(),
        "a success never hints: {result}"
    );
}

#[cfg(unix)]
#[test]
fn a_model_answer_that_quotes_a_sandbox_denial_earns_no_hint_but_stderr_does() {
    let home = tempfile::tempdir().expect("home");
    let repository = tempfile::tempdir().expect("repository");
    let repo = repository.path().to_str().expect("repository path");

    let quoting = executable_provider(
        home.path(),
        "fake-claude-quoting",
        "#!/bin/sh\nprintf 'The command failed with Operation not permitted, as expected.\\n'\nexit 1\n",
    );
    let output = rune(home.path())
        .args([
            "--json",
            "run",
            "sol@claude",
            "Review",
            "--repo",
            repo,
            "--binary",
            quoting.to_str().expect("provider path"),
        ])
        .output()
        .expect("run output");
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).expect("run JSON");
    assert_eq!(result["kind"], "exit");
    assert!(result["hint"].is_null(), "{result}");

    let denied = executable_provider(
        home.path(),
        "fake-claude-denied",
        "#!/bin/sh\nprintf 'open: Operation not permitted (os error 1)\\n' >&2\nexit 1\n",
    );
    let output = rune(home.path())
        .args([
            "--json",
            "run",
            "sol@claude",
            "Review",
            "--repo",
            repo,
            "--binary",
            denied.to_str().expect("provider path"),
        ])
        .output()
        .expect("run output");
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).expect("run JSON");
    assert!(
        result["hint"]
            .as_str()
            .is_some_and(|hint| hint.contains("outer sandbox")),
        "{result}"
    );
}

#[cfg(unix)]
#[test]
fn json_keeps_total_usage_unknown_when_input_usage_is_unknown() {
    let home = tempfile::tempdir().expect("home");
    let state = tempfile::tempdir().expect("state");
    let repository = jj_repository(home.path());
    let provider = executable_provider(
        home.path(),
        "fake-agy",
        r#"#!/bin/sh
printf '%s\n' '{"response":"provider reply","usage":{"output_tokens":17}}'
"#,
    );

    let output = rune_isolated(home.path(), state.path())
        .args([
            "--json",
            "run",
            "agy",
            "Review this repository",
            "--repo",
            repository.path().to_str().expect("repository path"),
            "--binary",
            provider.to_str().expect("provider path"),
            "--mode",
            "workspace-write",
        ])
        .output()
        .expect("run output");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).expect("run JSON");
    let usage = result
        .get("usage")
        .and_then(serde_json::Value::as_object)
        .expect("usage object");
    let output_tokens = usage.get("output_tokens").expect("output_tokens key");
    let input_tokens = usage.get("input_tokens").expect("input_tokens key");
    let total_tokens = usage.get("total_tokens").expect("total_tokens key");

    assert_eq!(output_tokens.as_f64(), Some(17.0));
    assert!(input_tokens.is_null());
    assert!(total_tokens.is_null());
}

/// Run one fake harness through `rune --json run` and return the exit code
/// and the JSON object on stdout.
#[cfg(unix)]
fn json_run(
    home: &std::path::Path,
    route: &str,
    name: &str,
    script: &str,
) -> (Option<i32>, serde_json::Value) {
    let repository = plain_repository();
    let repo = repository.path().to_str().expect("repository path");
    let provider = executable_provider(home, name, script);
    let output = rune(home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("GIT_CONFIG_GLOBAL", home.join(".gitconfig"))
        .env("RUNE_STATE_DIR", home.join("state"))
        .args([
            "--json",
            "run",
            route,
            "Review",
            "--repo",
            repo,
            "--binary",
            provider.to_str().expect("provider path"),
        ])
        .output()
        .expect("run output");
    (output.status.code(), confirmation_of(&output))
}

/// A fake claude that prints one JSON result whose text is `answer`,
/// read from a file beside it: a long answer stays out of the script.
#[cfg(unix)]
fn claude_result_fake(home: &std::path::Path, answer: &str) -> String {
    let result = home.join("result.json");
    let object = serde_json::json!({
        "type": "result",
        "subtype": "success",
        "is_error": false,
        "result": answer,
    });
    std::fs::write(&result, object.to_string()).expect("result file");
    format!("#!/bin/sh\ncat '{}'\n", result.display())
}

/// A credential a fake claude echoes into `modelUsage` leaves the JSON
/// result and the result file like one echoed into the text.
#[cfg(unix)]
#[test]
fn claude_json_redacts_a_credential_echoed_in_the_model_usage() {
    let home = tempfile::tempdir().expect("home");
    let repository = plain_repository();
    let repo = repository.path().to_str().expect("repository path");
    let config_dir = home.path().join(".config/rune");
    std::fs::create_dir_all(&config_dir).expect("config directory");
    std::fs::write(
        config_dir.join("config.yaml"),
        "launch:\n  profiles:\n    claude:\n      tokened:\n        env:\n          ANTHROPIC_AUTH_TOKEN: fake-route-secret\n",
    )
    .expect("config");
    let provider = executable_provider(
        home.path(),
        "fake-claude",
        r#"#!/bin/sh
printf '{"type":"result","subtype":"success","is_error":false,"result":"reply","modelUsage":{"%s":{"outputTokens":7,"note":"token %s"}}}\n' "$ANTHROPIC_AUTH_TOKEN" "$ANTHROPIC_AUTH_TOKEN"
"#,
    );
    let seat = repository.path().join("seat.json");

    let output = rune(home.path())
        .env("XDG_CONFIG_HOME", home.path().join(".config"))
        .env("GIT_CONFIG_GLOBAL", home.path().join(".gitconfig"))
        .env("RUNE_STATE_DIR", home.path().join("state"))
        .args([
            "--json",
            "run",
            "tokened@claude",
            "Review",
            "--repo",
            repo,
            "--binary",
            provider.to_str().expect("provider path"),
            "--output",
        ])
        .arg(&seat)
        .output()
        .expect("run output");
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let printed = String::from_utf8_lossy(&output.stdout);
    let written = std::fs::read_to_string(&seat).expect("seat file");
    assert!(!printed.contains("fake-route-secret"), "{printed}");
    assert!(!written.contains("fake-route-secret"), "{written}");
    // The result lives in the file; stdout confirms the write.
    let result: serde_json::Value =
        serde_json::from_str(&written).expect("one JSON object in the file");
    assert_eq!(
        result["models"],
        serde_json::json!(["<redacted>"]),
        "{result}"
    );
    assert_eq!(
        result["model_usage"]["<redacted>"]["note"], "token <redacted>",
        "{result}"
    );
    assert_eq!(
        result["model_usage"]["<redacted>"]["outputTokens"], 7,
        "{result}"
    );
}

/// A failed turn whose usage holds a negative count still fails the run:
/// the malformed count is unknown, the error event stays.
#[cfg(unix)]
#[test]
fn codex_failed_turn_with_a_negative_count_still_fails_the_run() {
    let home = tempfile::tempdir().expect("home");
    let (code, result) = json_run(
        home.path(),
        "codex",
        "fake-codex",
        r#"#!/bin/sh
printf '%s\n' '{"type":"turn.failed","error":{"message":"turn aborted"},"usage":{"input_tokens":-1,"output_tokens":2}}'
"#,
    );
    assert_eq!(code, Some(1), "{result}");
    assert_eq!(result["kind"], "surface_error", "{result}");
    assert_eq!(
        result["details"]["harness_errors"],
        serde_json::json!(["turn aborted"]),
        "{result}"
    );
}

#[cfg(unix)]
#[test]
fn opencode_session_error_with_a_negative_count_still_fails_the_run() {
    let home = tempfile::tempdir().expect("home");
    let (code, result) = json_run(
        home.path(),
        "opencode",
        "fake-opencode",
        r#"#!/bin/sh
printf '%s\n' '{"type":"text","part":{"messageID":"m1","text":"partial"}}'
printf '%s\n' '{"type":"session.error","properties":{"error":{"data":{"message":"route failed"}}},"part":{"tokens":{"input":-1}}}'
"#,
    );
    assert_eq!(code, Some(1), "{result}");
    assert_eq!(result["kind"], "surface_error", "{result}");
    assert_eq!(
        result["details"]["message"], "opencode session error: route failed",
        "{result}"
    );
}

/// A count out of range (`1e999`) fails serde's number parse where a
/// negative one fails its own check. The failure event around it still
/// fails the run.
#[cfg(unix)]
#[test]
fn codex_failed_turn_with_a_count_out_of_range_still_fails_the_run() {
    let home = tempfile::tempdir().expect("home");
    let (code, result) = json_run(
        home.path(),
        "codex",
        "fake-codex",
        r#"#!/bin/sh
printf '%s\n' '{"type":"item.completed","item":{"type":"agent_message","text":"partial"}}'
printf '%s\n' '{"type":"turn.failed","error":{"message":"turn aborted"},"usage":{"input_tokens":1e999,"output_tokens":2}}'
"#,
    );
    assert_eq!(code, Some(1), "{result}");
    assert_eq!(result["kind"], "surface_error", "{result}");
    assert_eq!(
        result["details"]["harness_errors"],
        serde_json::json!(["turn aborted"]),
        "{result}"
    );
}

#[cfg(unix)]
#[test]
fn opencode_session_error_with_a_count_out_of_range_still_fails_the_run() {
    let home = tempfile::tempdir().expect("home");
    let (code, result) = json_run(
        home.path(),
        "opencode",
        "fake-opencode",
        r#"#!/bin/sh
printf '%s\n' '{"type":"text","part":{"messageID":"m1","text":"partial"}}'
printf '%s\n' '{"type":"session.error","properties":{"error":{"data":{"message":"route failed"}}},"part":{"tokens":{"input":1e999}}}'
"#,
    );
    assert_eq!(code, Some(1), "{result}");
    assert_eq!(result["kind"], "surface_error", "{result}");
    assert_eq!(
        result["details"]["message"], "opencode session error: route failed",
        "{result}"
    );
}

/// A JSON line rune cannot read at all fails a clean run, named by its
/// line on stdout: the line may be the one that names a failure.
#[cfg(unix)]
#[test]
fn codex_unreadable_event_line_fails_a_clean_run() {
    let home = tempfile::tempdir().expect("home");
    let (code, result) = json_run(
        home.path(),
        "codex",
        "fake-codex",
        r#"#!/bin/sh
printf '%s\n' '{"type":"item.completed","item":{"type":"agent_message","text":"partial"}}'
printf '%s\n' '{"type":"turn.failed","error":{"message":"turn aborted"'
"#,
    );
    assert_eq!(code, Some(1), "{result}");
    assert_eq!(result["kind"], "surface_error", "{result}");
    assert_unreadable_line(&result, "codex exec", 2);
}

/// A failed turn fails the run whatever its message holds: one that names
/// no message is reported for the event, and the partial text never passes
/// as the answer.
#[cfg(unix)]
#[test]
fn codex_failed_turn_without_a_message_fails_the_run() {
    let home = tempfile::tempdir().expect("home");
    let (code, result) = json_run(
        home.path(),
        "codex",
        "fake-codex",
        r#"#!/bin/sh
printf '%s\n' '{"type":"item.completed","item":{"type":"agent_message","text":"partial"}}'
printf '%s\n' '{"type":"turn.failed","error":{"message":null}}'
"#,
    );
    assert_eq!(code, Some(1), "{result}");
    assert_eq!(result["kind"], "surface_error", "{result}");
    assert_eq!(
        result["details"]["message"], "codex exec reported an error and no final agent message",
        "{result}"
    );
    assert_eq!(
        result["details"]["harness_errors"],
        serde_json::json!(["turn.failed names no message"]),
        "{result}"
    );
}

/// The message of a run that failed on a JSON line rune cannot read: the
/// tool, the line on stdout, and serde's reason for the truncated object.
#[cfg(unix)]
fn assert_unreadable_line(result: &serde_json::Value, tool: &str, line: usize) {
    let message = result["details"]["message"].as_str().unwrap_or_default();
    let prefix =
        format!("{tool} printed a JSON line rune cannot read (stdout line {line}, column ");
    assert!(message.starts_with(&prefix), "{result}");
    assert!(
        message.ends_with(": EOF while parsing an object)"),
        "{result}"
    );
}

#[cfg(unix)]
#[test]
fn opencode_unreadable_event_line_fails_a_clean_run() {
    let home = tempfile::tempdir().expect("home");
    let (code, result) = json_run(
        home.path(),
        "opencode",
        "fake-opencode",
        r#"#!/bin/sh
printf '%s\n' '{"type":"text","part":{"messageID":"m1","text":"reply"}}'
printf '%s\n' '{"type":"session.error","properties":{"error":{"data":{"message":"route failed"'
"#,
    );
    assert_eq!(code, Some(1), "{result}");
    assert_eq!(result["kind"], "surface_error", "{result}");
    assert_unreadable_line(&result, "opencode run", 2);
}

#[cfg(unix)]
#[test]
fn claude_unreadable_line_before_the_result_fails_the_run() {
    let home = tempfile::tempdir().expect("home");
    let (code, result) = json_run(
        home.path(),
        "sol@claude",
        "fake-claude",
        r#"#!/bin/sh
printf '%s\n' '{"type":"system","subtype":"init"'
printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"result":"reply"}'
"#,
    );
    assert_eq!(code, Some(1), "{result}");
    assert_eq!(result["kind"], "surface_error", "{result}");
    assert_unreadable_line(&result, "claude print", 1);
}

/// A field of claude's result rune does not report is skipped as it is
/// read, never held: 24 MiB of padding passes with no tree built of it.
/// The memory bound itself is checked by hand.
#[cfg(unix)]
#[test]
fn claude_result_padding_passes_within_the_capture() {
    let home = tempfile::tempdir().expect("home");
    let (code, result) = json_run(
        home.path(),
        "sol@claude",
        "fake-claude",
        r#"#!/bin/sh
printf '%s' '{"type":"result","subtype":"success","is_error":false,"result":"reply","padding":[0'
yes ',0' | tr -d '\n' | head -c 25165824
printf '%s\n' ']}'
"#,
    );
    assert_eq!(code, Some(0), "{result}");
    assert_eq!(result["text"], "reply", "{result}");
}

#[cfg(unix)]
const MIB: usize = 1024 * 1024;

/// The fake claude bodies the memory test runs, from the smallest expected
/// peak to the largest, each with the failure kind it ends in: an answer at
/// the output limit, a result padded with a flat array near the capture, a
/// `--verbose` array whose first element is that padding, stderr near the
/// capture, a failed result whose text fills the capture, and a flood of
/// each stream.
#[cfg(unix)]
fn claude_memory_cases() -> [(&'static str, String, Option<&'static str>); 9] {
    let result_prefix = "printf '%s' '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"reply\"";
    let padding = |bytes: usize| format!("yes ',0' | tr -d '\\n' | head -c {bytes}\n");
    let flat = |bytes: usize| {
        format!(
            "{result_prefix},\"padding\":[0'\n{}printf '%s\\n' ']}}'\n",
            padding(bytes)
        )
    };
    let flood = "exec yes xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx";
    [
        ("baseline", format!("{result_prefix}}}'\n"), None),
        (
            "answer_8MiB",
            format!(
                "printf '%s' '{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"'\nyes a | tr -d '\\n' | head -c {}\nprintf '%s\\n' '\"}}'\n",
                8 * MIB - 1
            ),
            None,
        ),
        ("flat_array_24MiB", flat(24 * MIB), None),
        ("flat_array_48MiB", flat(48 * MIB), None),
        (
            "verbose_array_48MiB",
            format!(
                "printf '%s' '[{{\"type\":\"system\",\"subtype\":\"init\",\"padding\":[0'\n{}printf '%s\\n' ']}},{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"reply\"}}]'\n",
                padding(48 * MIB)
            ),
            None,
        ),
        (
            "stderr_48MiB",
            format!(
                "yes 'warning: still working' | head -c {} >&2\n{result_prefix}}}'\n",
                48 * MIB
            ),
            None,
        ),
        (
            "failed_result_54MiB",
            format!(
                "printf '%s' '{{\"type\":\"result\",\"subtype\":\"error_during_execution\",\"is_error\":true,\"result\":\"'\nyes a | tr -d '\\n' | head -c {}\nprintf '%s\\n' '\"}}'\n",
                54 * MIB
            ),
            Some("surface_error"),
        ),
        ("flood_stdout", format!("{flood}\n"), Some("output_limit")),
        (
            "flood_stderr",
            format!("{flood} >&2\n"),
            Some("output_limit"),
        ),
    ]
}

/// The peak memory of a claude run, as `getrusage` reports it for the
/// children of this process, over the outputs that cost the most. The bound
/// is four times claude's stdout capture of seven output limits, as the
/// surface states. The kernel reports the largest resident set among the
/// children reaped so far, so each case prints the peak of every case up
/// to it, and the cases run from the smallest expected peak to the largest.
/// Ignored by default: each case takes seconds, so it is a check by hand,
/// run alone with `--ignored --nocapture`.
#[cfg(unix)]
#[test]
#[ignore = "measures the peak memory of its children; run alone by hand with --ignored --nocapture"]
fn claude_run_memory_stays_under_four_times_the_capture() {
    const CAPTURE: usize = 7 * 8 * MIB;
    const BOUND: usize = 4 * CAPTURE;
    // Apple reports the peak in bytes, the other unix systems in KiB.
    const RSS_UNIT: usize = if cfg!(target_vendor = "apple") {
        1
    } else {
        1024
    };
    for (name, body, failure_kind) in claude_memory_cases() {
        let home = tempfile::tempdir().expect("home");
        let repository = plain_repository();
        let provider =
            executable_provider(home.path(), "fake-claude", &format!("#!/bin/sh\n{body}"));
        let output = support::rune_process()
            .env("HOME", home.path())
            .env("CLIPROXY_API_KEY", "test-token")
            .env("XDG_CONFIG_HOME", home.path().join(".config"))
            .env("GIT_CONFIG_GLOBAL", home.path().join(".gitconfig"))
            .env("RUNE_STATE_DIR", home.path().join("state"))
            .args(["--json", "run", "sol@claude", "Review", "--repo"])
            .arg(repository.path())
            .arg("--binary")
            .arg(&provider)
            .args(["--timeout", "60s"])
            .output()
            .expect("run rune");
        let status = output.status;
        let usage = nix::sys::resource::getrusage(nix::sys::resource::UsageWho::RUSAGE_CHILDREN)
            .expect("getrusage");
        let peak = usize::try_from(usage.max_rss()).unwrap_or(0) * RSS_UNIT;
        let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap_or_default();
        println!(
            "{name}: peak {} MiB, exit {:?}, kind {}, bound {} MiB",
            peak / MIB,
            status.code(),
            result["kind"],
            BOUND / MIB
        );
        if let Some(kind) = failure_kind {
            assert_eq!(result["kind"], kind, "{name}: {result}");
        } else {
            assert_eq!(status.code(), Some(0), "{name}: {result}");
            assert!(
                result["text"]
                    .as_str()
                    .is_some_and(|text| text.starts_with("reply") || text.starts_with("aaaa")),
                "{name}: {}",
                result["kind"]
            );
        }
        assert!(
            peak < BOUND,
            "{name}: peak {} MiB is over the {} MiB bound",
            peak / MIB,
            BOUND / MIB
        );
    }
}

/// The message array `--verbose` makes of claude's output (also set by a
/// `viewMode` of `verbose` in the user's settings) ends with the result.
#[cfg(unix)]
#[test]
fn claude_verbose_array_output_passes_with_its_terminal_result() {
    let home = tempfile::tempdir().expect("home");
    let (code, result) = json_run(
        home.path(),
        "sol@claude",
        "fake-claude",
        r#"#!/bin/sh
printf '%s\n' '[{"type":"system","subtype":"init","session_id":"s1"},{"type":"assistant","message":{"content":[{"type":"text","text":"PING"}]}},{"type":"result","subtype":"success","is_error":false,"result":"PING","usage":{"input_tokens":1,"cache_creation_input_tokens":0,"cache_read_input_tokens":0,"output_tokens":2},"modelUsage":{"claude-opus-4-6":{"outputTokens":2}}}]'
"#,
    );
    assert_eq!(code, Some(0), "{result}");
    assert_eq!(result["text"], "PING", "{result}");
    assert_eq!(result["usage"]["total_tokens"], 3, "{result}");
    assert_eq!(
        result["models"],
        serde_json::json!(["claude-opus-4-6"]),
        "{result}"
    );
}

#[cfg(unix)]
#[test]
fn claude_success_result_with_errors_fails_the_run() {
    let home = tempfile::tempdir().expect("home");
    let (code, result) = json_run(
        home.path(),
        "sol@claude",
        "fake-claude",
        r#"#!/bin/sh
printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"result":"done","errors":["tool denied"]}'
"#,
    );
    assert_eq!(code, Some(1), "{result}");
    assert_eq!(result["kind"], "surface_error", "{result}");
    assert_eq!(
        result["details"]["message"], "claude print reported errors beside a success",
        "{result}"
    );
    assert_eq!(
        result["details"]["harness_errors"],
        serde_json::json!(["tool denied", "done"]),
        "{result}"
    );
}

/// An answer that fits the output limit passes whatever its JSON
/// escaping costs on stdout: the limit judges the decoded answer.
#[cfg(unix)]
#[test]
fn claude_answer_that_fits_the_limit_passes_whatever_its_escaping_costs() {
    let home = tempfile::tempdir().expect("home");
    let answer = "\\".repeat(4_300_000);
    let (code, result) = json_run(
        home.path(),
        "sol@claude",
        "fake-claude",
        &claude_result_fake(home.path(), &answer),
    );
    assert_eq!(code, Some(0), "{}", result["kind"]);
    assert_eq!(result["text"].as_str().map(str::len), Some(answer.len()));
}

/// The limit stays bounded: a decoded answer over it fails the run the
/// way a plain stream over it did, with the ordinary limit named.
#[cfg(unix)]
#[test]
fn claude_decoded_answer_over_the_limit_fails_as_output_limit() {
    let home = tempfile::tempdir().expect("home");
    let answer = "x".repeat(8 * 1024 * 1024 + 1);
    let (code, result) = json_run(
        home.path(),
        "sol@claude",
        "fake-claude",
        &claude_result_fake(home.path(), &answer),
    );
    assert_eq!(code, Some(125), "{}", result["kind"]);
    assert_eq!(result["kind"], "output_limit", "{}", result["kind"]);
    assert_eq!(result["details"]["stream"], "stdout");
    assert_eq!(result["details"]["limit"], 8 * 1024 * 1024);
}

/// A sum that overflows is unknown, never the wrapped number a later
/// step lands on.
#[cfg(unix)]
#[test]
fn opencode_overflowing_step_sum_reports_an_unknown_count() {
    let home = tempfile::tempdir().expect("home");
    let (code, result) = json_run(
        home.path(),
        "opencode",
        "fake-opencode",
        &format!(
            concat!(
                "#!/bin/sh\n",
                "printf '%s\\n' '{{\"type\":\"text\",\"part\":{{\"messageID\":\"m1\",\"text\":\"opencode reply\"}}}}'\n",
                "printf '%s\\n' '{{\"type\":\"step_finish\",\"part\":{{\"tokens\":{{\"input\":{max},\"output\":1}}}}}}'\n",
                "printf '%s\\n' '{{\"type\":\"step_finish\",\"part\":{{\"tokens\":{{\"input\":1,\"output\":1}}}}}}'\n",
                "printf '%s\\n' '{{\"type\":\"step_finish\",\"part\":{{\"tokens\":{{\"input\":7,\"output\":1}}}}}}'\n",
            ),
            max = u64::MAX
        ),
    );
    assert_eq!(code, Some(0), "{result}");
    assert!(result["usage"]["input_tokens"].is_null(), "{result}");
    assert_eq!(result["usage"]["output_tokens"], 3, "{result}");
}

/// A failed subtype keeps its text as a harness error whatever the error
/// flag says: one predicate decides the verdict and the messages.
#[cfg(unix)]
#[test]
fn claude_failed_subtype_without_the_error_flag_keeps_its_text_as_a_harness_error() {
    let home = tempfile::tempdir().expect("home");
    let (code, result) = json_run(
        home.path(),
        "sol@claude",
        "fake-claude",
        r#"#!/bin/sh
printf '%s\n' '{"type":"result","subtype":"error_max_turns","is_error":false,"result":"Reached the turn limit"}'
"#,
    );
    assert_eq!(code, Some(1), "{result}");
    assert_eq!(
        result["details"]["message"], "claude print reported error_max_turns",
        "{result}"
    );
    assert_eq!(
        result["details"]["harness_errors"],
        serde_json::json!(["Reached the turn limit"]),
        "{result}"
    );
}

#[cfg(unix)]
#[test]
fn claude_duplicate_error_messages_appear_once() {
    let home = tempfile::tempdir().expect("home");
    let (code, result) = json_run(
        home.path(),
        "sol@claude",
        "fake-claude",
        r#"#!/bin/sh
printf '%s\n' 'API Error: 429 rate limited'
printf '%s\n' 'API Error: 429 rate limited'
printf '%s\n' '{"type":"result","subtype":"error_during_execution","is_error":true,"result":"quota gone","errors":["API Error: 429 rate limited","quota gone","quota gone"]}'
"#,
    );
    assert_eq!(code, Some(1), "{result}");
    assert_eq!(
        result["details"]["harness_errors"],
        serde_json::json!(["API Error: 429 rate limited", "quota gone"]),
        "{result}"
    );
}

#[cfg(unix)]
#[test]
fn claude_empty_model_usage_names_no_models() {
    let home = tempfile::tempdir().expect("home");
    let (code, result) = json_run(
        home.path(),
        "sol@claude",
        "fake-claude",
        r#"#!/bin/sh
printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"result":"provider reply","modelUsage":{}}'
"#,
    );
    assert_eq!(code, Some(0), "{result}");
    assert!(result.get("models").is_none(), "{result}");
    assert!(result.get("model_usage").is_none(), "{result}");
}

#[cfg(unix)]
#[test]
fn claude_json_reports_the_usage_and_the_models_it_used() {
    let home = tempfile::tempdir().expect("home");
    let repository = plain_repository();
    let repo = repository.path().to_str().expect("repository path");
    let provider = executable_provider(
        home.path(),
        "fake-claude",
        r#"#!/bin/sh
printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"result":"provider reply","usage":{"input_tokens":11,"cache_creation_input_tokens":3,"cache_read_input_tokens":5,"output_tokens":7},"modelUsage":{"claude-opus-4-6":{"inputTokens":11,"outputTokens":7}},"session_id":"s-1"}'
"#,
    );
    let seat = repository.path().join("seat.json");

    let output = rune(home.path())
        .args([
            "--json",
            "run",
            "sol@claude",
            "Review",
            "--repo",
            repo,
            "--binary",
            provider.to_str().expect("provider path"),
            "--output",
        ])
        .arg(&seat)
        .output()
        .expect("run output");
    assert!(output.status.success(), "{output:?}");
    let written: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&seat).expect("seat file"))
            .expect("one JSON object in the file");
    assert_eq!(written["text"], "provider reply", "{written}");
    assert_eq!(
        written["usage"],
        serde_json::json!({
            "input_tokens": 11,
            "cache_creation_input_tokens": 3,
            "cache_read_input_tokens": 5,
            "output_tokens": 7,
            "reasoning_output_tokens": null,
            "total_tokens": 26,
        }),
        "{written}"
    );
    assert_eq!(written["completion_tokens"], 7.0, "{written}");
    assert_eq!(
        written["models"],
        serde_json::json!(["claude-opus-4-6"]),
        "{written}"
    );
    assert_eq!(
        written["model_usage"]["claude-opus-4-6"]["outputTokens"], 7,
        "{written}"
    );
}

#[cfg(unix)]
#[test]
fn claude_json_names_no_models_when_the_result_reports_none() {
    let home = tempfile::tempdir().expect("home");
    let (code, result) = json_run(
        home.path(),
        "sol@claude",
        "fake-claude",
        "#!/bin/sh\nprintf '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"provider reply\"}\\n'\n",
    );
    assert_eq!(code, Some(0), "{result}");
    assert_eq!(result["text"], "provider reply", "{result}");
    assert!(result.get("models").is_none(), "{result}");
    assert!(result.get("model_usage").is_none(), "{result}");
    assert!(result["usage"]["output_tokens"].is_null(), "{result}");
    assert!(result["usage"]["total_tokens"].is_null(), "{result}");
    assert!(result["completion_tokens"].is_null(), "{result}");
}

#[cfg(unix)]
#[test]
fn claude_error_result_with_a_clean_exit_fails_the_run() {
    let home = tempfile::tempdir().expect("home");
    let (code, result) = json_run(
        home.path(),
        "sol@claude",
        "fake-claude",
        r#"#!/bin/sh
printf '%s\n' '{"type":"result","subtype":"error_during_execution","is_error":true,"result":"Provider quota exhausted","errors":["Provider quota exhausted"]}'
"#,
    );
    assert_eq!(code, Some(1), "{result}");
    assert_eq!(result["kind"], "surface_error", "{result}");
    assert_eq!(
        result["details"]["message"], "claude print reported error_during_execution",
        "{result}"
    );
    assert_eq!(
        result["details"]["harness_errors"],
        serde_json::json!(["Provider quota exhausted"]),
        "{result}"
    );
}

/// The text of a failed result is a harness error, cut to 4,000 characters
/// with a mark at the cut: the JSON output never repeats a long answer.
#[cfg(unix)]
#[test]
fn claude_failed_result_text_is_cut_at_the_harness_error_cap() {
    let home = tempfile::tempdir().expect("home");
    let (code, result) = json_run(
        home.path(),
        "sol@claude",
        "fake-claude",
        r#"#!/bin/sh
printf '%s' '{"type":"result","subtype":"error_max_turns","is_error":true,"result":"'
yes a | tr -d '\n' | head -c 10000
printf '%s\n' '"}'
"#,
    );
    assert_eq!(code, Some(1), "{result}");
    assert_eq!(result["kind"], "surface_error", "{result}");
    let errors = result["details"]["harness_errors"]
        .as_array()
        .expect("harness errors");
    assert_eq!(errors.len(), 1, "{result}");
    let error = errors[0].as_str().expect("one text");
    let ends: String = error
        .chars()
        .skip(error.chars().count().saturating_sub(12))
        .collect();
    assert_eq!(error.chars().count(), 4000, "ends with {ends:?}");
    assert!(error.starts_with("aaaa"), "ends with {ends:?}");
    assert!(error.ends_with("a…[cut]"), "ends with {ends:?}");
}

#[cfg(unix)]
#[test]
fn claude_output_without_a_result_object_fails_the_run() {
    let home = tempfile::tempdir().expect("home");
    let (code, result) = json_run(
        home.path(),
        "sol@claude",
        "fake-claude",
        "#!/bin/sh\nprintf 'plain text\\n'\n",
    );
    assert_eq!(code, Some(1), "{result}");
    assert_eq!(result["kind"], "surface_error", "{result}");
    assert!(
        result["details"]["message"]
            .as_str()
            .is_some_and(|message| message.starts_with("claude print returned no JSON result")),
        "{result}"
    );
    assert_eq!(result["details"]["stdout_tail"], "plain text", "{result}");
}

#[cfg(unix)]
#[test]
fn codex_json_reports_the_turn_usage_and_no_models() {
    let home = tempfile::tempdir().expect("home");
    let (code, result) = json_run(
        home.path(),
        "codex",
        "fake-codex",
        r#"#!/bin/sh
printf '%s\n' '{"type":"item.completed","item":{"type":"agent_message","text":"codex reply"}}'
printf '%s\n' '{"type":"turn.completed","usage":{"input_tokens":100,"cached_input_tokens":60,"cache_write_input_tokens":10,"output_tokens":20,"reasoning_output_tokens":5}}'
"#,
    );
    assert_eq!(code, Some(0), "{result}");
    assert_eq!(result["text"], "codex reply", "{result}");
    assert_eq!(
        result["usage"],
        serde_json::json!({
            "input_tokens": 100,
            "cache_creation_input_tokens": 10,
            "cache_read_input_tokens": 60,
            "output_tokens": 20,
            "reasoning_output_tokens": 5,
            "total_tokens": 120,
        }),
        "{result}"
    );
    assert_eq!(result["completion_tokens"], 20.0, "{result}");
    assert!(result.get("models").is_none(), "{result}");
}

#[cfg(unix)]
#[test]
fn opencode_json_sums_the_step_usage_and_names_no_models() {
    let home = tempfile::tempdir().expect("home");
    let (code, result) = json_run(
        home.path(),
        "opencode",
        "fake-opencode",
        r#"#!/bin/sh
printf '%s\n' '{"type":"text","part":{"messageID":"m1","text":"opencode reply"}}'
printf '%s\n' '{"type":"step_finish","part":{"tokens":{"total":10,"input":5,"output":4,"reasoning":1,"cache":{"read":2,"write":0}}}}'
printf '%s\n' '{"type":"step_finish","part":{"tokens":{"total":20,"input":10,"output":8,"reasoning":1,"cache":{"read":3,"write":1}}}}'
"#,
    );
    assert_eq!(code, Some(0), "{result}");
    assert_eq!(result["text"], "opencode reply", "{result}");
    assert_eq!(
        result["usage"],
        serde_json::json!({
            "input_tokens": 15,
            "cache_creation_input_tokens": 1,
            "cache_read_input_tokens": 5,
            "output_tokens": 12,
            "reasoning_output_tokens": 2,
            "total_tokens": 30,
        }),
        "{result}"
    );
    assert!(result.get("models").is_none(), "{result}");
}

#[cfg(unix)]
#[test]
fn grok_json_reports_no_usage_and_no_models() {
    let home = tempfile::tempdir().expect("home");
    let (code, result) = json_run(
        home.path(),
        "grok",
        "fake-grok",
        "#!/bin/sh\nprintf '%s\\n' '{\"text\":\"grok reply\"}'\n",
    );
    assert_eq!(code, Some(0), "{result}");
    assert_eq!(result["text"], "grok reply", "{result}");
    assert!(result.get("models").is_none(), "{result}");
    assert!(result.get("model_usage").is_none(), "{result}");
    let usage = result["usage"].as_object().expect("usage object");
    assert!(usage.values().all(serde_json::Value::is_null), "{result}");
    assert!(result["completion_tokens"].is_null(), "{result}");
}

#[test]
fn dry_run_reports_the_session_name_and_the_flag_that_carries_it() {
    let home = tempfile::tempdir().expect("home");
    let repository = tempfile::tempdir().expect("repository");

    rune(home.path())
        .args([
            "run",
            "sol@claude",
            "Review this repository",
            "--repo",
            repository.path().to_str().expect("repository path"),
            "--dry-run",
            "--session-name",
            "claude/runedeck/mods/council",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "session_name: claude/runedeck/mods/council",
        ))
        .stdout(predicate::str::contains("session_name_flag: --name"));
}

#[test]
fn dry_run_without_a_session_name_says_none() {
    let home = tempfile::tempdir().expect("home");
    let repository = tempfile::tempdir().expect("repository");

    rune(home.path())
        .args([
            "run",
            "sol@claude",
            "Review this repository",
            "--repo",
            repository.path().to_str().expect("repository path"),
            "--dry-run",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("session_name: none"))
        .stdout(predicate::str::contains("session_name_flag: --name"));
}

#[cfg(unix)]
#[test]
fn dry_run_reports_a_session_name_the_harness_cannot_take() {
    // agy has no flag for a session name: the plan says so, and nothing is sent.
    let home = tempfile::tempdir().expect("home");
    let state = tempfile::tempdir().expect("state");
    let repository = jj_repository(home.path());

    rune_isolated(home.path(), state.path())
        .args([
            "run",
            "agy",
            "Review this repository",
            "--repo",
            repository.path().to_str().expect("repository path"),
            "--dry-run",
            "--mode",
            "workspace-write",
            "--session-name",
            "agy/runedeck/mods/council",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "session_name: agy/runedeck/mods/council",
        ))
        .stdout(predicate::str::contains("session_name_flag: none"));
}

#[test]
fn dry_run_reports_the_answer_only_mode() {
    let home = tempfile::tempdir().expect("home");
    let repository = tempfile::tempdir().expect("repository");

    rune(home.path())
        .args([
            "run",
            "sol@claude",
            "Review this repository",
            "--repo",
            repository.path().to_str().expect("repository path"),
            "--dry-run",
            "--mode",
            "answer-only",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("mode: answer-only"));
}

#[cfg(unix)]
#[test]
fn answer_only_run_starts_claude_with_no_tools() {
    let home = tempfile::tempdir().expect("home");
    let repository = tempfile::tempdir().expect("repository");
    let provider = executable_provider(
        home.path(),
        "fake-claude",
        r#"#!/bin/sh
printf '%s\n' "$@" > "$(dirname "$0")/argv.txt"
printf '{"type":"result","subtype":"success","is_error":false,"result":"answer reply"}\n'
"#,
    );

    rune(home.path())
        .args([
            "--json",
            "run",
            "sol@claude",
            "Review this repository",
            "--repo",
            repository.path().to_str().expect("repository path"),
            "--binary",
            provider.to_str().expect("provider path"),
            "--mode",
            "answer-only",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("answer reply"));

    let recorded = std::fs::read_to_string(home.path().join("argv.txt")).expect("recorded argv");
    let argv: Vec<&str> = recorded.lines().collect();
    assert!(
        argv.windows(2)
            .any(|pair| pair[0] == "--tools" && pair[1].is_empty()),
        "argv: {argv:?}"
    );
    assert!(!argv.contains(&"Read,Glob,Grep"), "argv: {argv:?}");
}

/// A fake harness that records its environment beside itself and answers.
#[cfg(unix)]
fn env_recording_provider(home: &std::path::Path, name: &str) -> std::path::PathBuf {
    executable_provider(
        home,
        name,
        r#"#!/bin/sh
env > "$(dirname "$0")/env.txt"
printf '{"type":"result","subtype":"success","is_error":false,"result":"ok"}\n'
"#,
    )
}

#[cfg(unix)]
fn recorded_env(home: &std::path::Path) -> Vec<String> {
    std::fs::read_to_string(home.join("env.txt"))
        .expect("recorded env")
        .lines()
        .map(str::to_string)
        .collect()
}

#[cfg(unix)]
fn has_key(env: &[String], key: &str) -> bool {
    env.iter().any(|line| {
        line.strip_prefix(key)
            .is_some_and(|rest| rest.starts_with('='))
    })
}

#[cfg(unix)]
#[test]
fn desktop_session_variables_do_not_reach_the_child() {
    let home = tempfile::tempdir().expect("home");
    let repository = tempfile::tempdir().expect("repository");
    let provider = env_recording_provider(home.path(), "fake-claude");

    rune(home.path())
        .env("CLAUDECODE", "1")
        .env("CLAUDE_CODE_ENTRYPOINT", "cli")
        .env("CLAUDE_CODE_SUBPROCESS_ENV_SCRUB", "1")
        .env("CODEX_SANDBOX", "seatbelt")
        .env("CLAUDE_CONFIG_DIR", "/owner/claude")
        .args([
            "run",
            "sol@claude",
            "Review this repository",
            "--repo",
            repository.path().to_str().expect("repository path"),
            "--binary",
            provider.to_str().expect("provider path"),
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("ok"));

    let env = recorded_env(home.path());
    for key in [
        "CLAUDECODE",
        "CLAUDE_CODE_ENTRYPOINT",
        "CLAUDE_CODE_SUBPROCESS_ENV_SCRUB",
        "CODEX_SANDBOX",
    ] {
        assert!(!has_key(&env, key), "{key} reached the child: {env:?}");
    }
    assert!(env.contains(&"CLAUDE_CONFIG_DIR=/owner/claude".to_string()));
    assert!(env.contains(&"ANTHROPIC_BASE_URL=http://127.0.0.1:8317".to_string()));
    assert!(env.contains(&"ANTHROPIC_MODEL=gpt-5.6-sol".to_string()));
    assert!(env.contains(&"ANTHROPIC_AUTH_TOKEN=test-token".to_string()));
}

#[cfg(unix)]
#[test]
fn native_claude_keeps_the_inherited_endpoint_and_credential() {
    let home = tempfile::tempdir().expect("home");
    let repository = tempfile::tempdir().expect("repository");
    let provider = env_recording_provider(home.path(), "fake-claude");

    rune(home.path())
        .env("ANTHROPIC_BASE_URL", "http://127.0.0.1:9/gateway")
        .env("ANTHROPIC_AUTH_TOKEN", "gateway-token")
        .args([
            "run",
            "claude",
            "Review this repository",
            "--repo",
            repository.path().to_str().expect("repository path"),
            "--binary",
            provider.to_str().expect("provider path"),
        ])
        .assert()
        .success();

    let env = recorded_env(home.path());
    assert!(env.contains(&"ANTHROPIC_BASE_URL=http://127.0.0.1:9/gateway".to_string()));
    assert!(env.contains(&"ANTHROPIC_AUTH_TOKEN=gateway-token".to_string()));
}

#[cfg(unix)]
#[test]
fn route_endpoint_without_a_credential_withholds_the_inherited_one() {
    let home = tempfile::tempdir().expect("home");
    let repository = tempfile::tempdir().expect("repository");
    let provider = env_recording_provider(home.path(), "fake-claude");
    let config_dir = home.path().join(".config/rune");
    std::fs::create_dir_all(&config_dir).expect("config directory");
    std::fs::write(
        config_dir.join("config.yaml"),
        "launch:\n  profiles:\n    claude:\n      bare:\n        env:\n          ANTHROPIC_BASE_URL: http://127.0.0.1:9/bare\n",
    )
    .expect("config");

    rune(home.path())
        .env("ANTHROPIC_BASE_URL", "http://127.0.0.1:9/gateway")
        .env("ANTHROPIC_AUTH_TOKEN", "gateway-token")
        .args([
            "run",
            "bare@claude",
            "Review this repository",
            "--repo",
            repository.path().to_str().expect("repository path"),
            "--binary",
            provider.to_str().expect("provider path"),
        ])
        .assert()
        .success();

    let env = recorded_env(home.path());
    assert!(env.contains(&"ANTHROPIC_BASE_URL=http://127.0.0.1:9/bare".to_string()));
    assert!(
        !has_key(&env, "ANTHROPIC_AUTH_TOKEN"),
        "the inherited credential reached the route endpoint: {env:?}"
    );
}

#[cfg(unix)]
#[test]
fn failed_run_shows_what_the_harness_wrote_on_both_streams() {
    let home = tempfile::tempdir().expect("home");
    let repository = tempfile::tempdir().expect("repository");
    let provider = executable_provider(
        home.path(),
        "fake-claude",
        r#"#!/bin/sh
printf '[claude-code:unrecognized_model] {"model":"gpt-5.6-sol"}\n' >&2
printf 'API Error: 400 {"error":{"message":"unknown model"}}\n'
exit 1
"#,
    );
    let repo = repository.path().to_str().expect("repository path");
    let binary = provider.to_str().expect("provider path");

    rune(home.path())
        .args([
            "run",
            "sol@claude",
            "Review",
            "--repo",
            repo,
            "--binary",
            binary,
        ])
        .assert()
        .code(1)
        .stderr(predicate::str::contains("process Exited(1)"))
        .stderr(predicate::str::contains("stdout tail:\n  API Error: 400"))
        .stderr(predicate::str::contains(
            "stderr tail:\n  [claude-code:unrecognized_model]",
        ));

    let output = rune(home.path())
        .args([
            "--json",
            "run",
            "sol@claude",
            "Review",
            "--repo",
            repo,
            "--binary",
            binary,
        ])
        .output()
        .expect("run output");
    assert_eq!(output.status.code(), Some(1));
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).expect("run JSON");
    assert_eq!(result["kind"], "exit");
    assert_eq!(result["details"]["exit_code"], 1);
    assert!(
        result["details"]["stdout_tail"]
            .as_str()
            .is_some_and(|tail| tail.starts_with("API Error: 400")),
        "{result}"
    );
    assert!(
        result["details"]["stderr_tail"]
            .as_str()
            .is_some_and(|tail| tail.contains("unrecognized_model")),
        "{result}"
    );
    assert!(result["hint"].is_null(), "{result}");
}

#[cfg(unix)]
#[test]
fn timed_out_run_reports_the_partial_output() {
    let home = tempfile::tempdir().expect("home");
    let repository = tempfile::tempdir().expect("repository");
    let provider = executable_provider(
        home.path(),
        "fake-claude",
        "#!/bin/sh\nprintf 'partial answer'\nsleep 5\n",
    );

    let output = rune(home.path())
        .args([
            "--json",
            "run",
            "sol@claude",
            "Review",
            "--repo",
            repository.path().to_str().expect("repository path"),
            "--binary",
            provider.to_str().expect("provider path"),
            "--timeout",
            "1s",
        ])
        .output()
        .expect("run output");
    assert_eq!(output.status.code(), Some(124));
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).expect("run JSON");
    assert_eq!(result["kind"], "timeout");
    assert_eq!(result["details"]["timeout_ms"], 1000);
    assert_eq!(result["details"]["stdout_tail"], "partial answer");
}

#[test]
fn dry_run_json_is_one_object_with_the_model_id_and_the_planned_argv() {
    let home = tempfile::tempdir().expect("home");
    let repository = tempfile::tempdir().expect("repository");

    let output = rune(home.path())
        .env("CLAUDECODE", "1")
        .args([
            "--json",
            "run",
            "sol@claude",
            "Review this repository",
            "--repo",
            repository.path().to_str().expect("repository path"),
            "--dry-run",
        ])
        .output()
        .expect("run output");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let result: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("one JSON object");

    assert_eq!(result["ok"], true);
    assert_eq!(result["kind"], "dry_run");
    assert_eq!(result["tool"], "claude");
    assert_eq!(result["model"], "sol");
    assert_eq!(result["model_id"], "gpt-5.6-sol");
    assert_eq!(result["base_url"], "http://127.0.0.1:8317");
    assert_eq!(result["mode"], "read-only");
    assert!(result["timeout"].is_null());
    assert!(result["session_name"].is_null());
    assert_eq!(result["stdin"], "<prompt>");
    let argv: Vec<&str> = result["argv"]
        .as_array()
        .expect("argv array")
        .iter()
        .filter_map(serde_json::Value::as_str)
        .collect();
    assert!(argv.contains(&"--print"), "{argv:?}");
    assert!(argv.contains(&"--allowedTools"), "{argv:?}");
    assert!(
        argv.windows(2)
            .any(|pair| pair == ["--model", "gpt-5.6-sol"]),
        "{argv:?}"
    );
    assert!(
        !argv
            .iter()
            .any(|part| part.contains("Review this repository")),
        "{argv:?}"
    );
    assert_eq!(result["env"]["ANTHROPIC_AUTH_TOKEN"], "<redacted>");
    assert_eq!(result["env"]["ANTHROPIC_BASE_URL"], "http://127.0.0.1:8317");
    assert!(
        !output
            .stdout
            .windows(10)
            .any(|window| window == b"test-token")
    );
    let removed: Vec<&str> = result["env_removed"]
        .as_array()
        .expect("env_removed array")
        .iter()
        .filter_map(serde_json::Value::as_str)
        .collect();
    assert!(removed.contains(&"CLAUDECODE"), "{removed:?}");
    assert!(result["repository"].as_str().is_some());
}

#[test]
fn dry_run_text_names_the_endpoint_from_the_environment_and_the_removed_keys() {
    let home = tempfile::tempdir().expect("home");
    let repository = tempfile::tempdir().expect("repository");

    rune(home.path())
        .env("CLAUDECODE", "1")
        .env("CLAUDE_CODE_ENTRYPOINT", "cli")
        .args([
            "run",
            "sol@claude",
            "Review this repository",
            "--repo",
            repository.path().to_str().expect("repository path"),
            "--dry-run",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("model_id: gpt-5.6-sol"))
        .stdout(predicate::str::contains("base_url: http://127.0.0.1:8317"))
        .stdout(predicate::str::contains("base_url: <none>").not())
        .stdout(predicate::str::contains(
            "--print --output-format json --permission-mode plan",
        ))
        .stdout(predicate::str::contains("stdin: <prompt>"))
        .stdout(predicate::str::contains("env_removed:\n"))
        .stdout(predicate::str::contains("\n  CLAUDECODE\n"))
        .stdout(predicate::str::contains("\n  CLAUDE_CODE_ENTRYPOINT\n"))
        .stdout(predicate::str::contains("Review this repository").not())
        .stdout(predicate::str::contains("test-token").not());
}

#[test]
fn dry_run_says_an_inherited_credential_was_withheld() {
    let home = tempfile::tempdir().expect("home");
    let repository = tempfile::tempdir().expect("repository");
    let config_dir = home.path().join(".config/rune");
    std::fs::create_dir_all(&config_dir).expect("config directory");
    std::fs::write(
        config_dir.join("config.yaml"),
        "launch:\n  profiles:\n    claude:\n      bare:\n        env:\n          ANTHROPIC_BASE_URL: http://127.0.0.1:9/bare\n",
    )
    .expect("config");

    rune(home.path())
        .env("ANTHROPIC_AUTH_TOKEN", "gateway-token")
        .args([
            "run",
            "bare@claude",
            "Review this repository",
            "--repo",
            repository.path().to_str().expect("repository path"),
            "--dry-run",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "ANTHROPIC_AUTH_TOKEN (inherited, withheld: the route sets ANTHROPIC_BASE_URL of the same family)",
        ))
        .stdout(predicate::str::contains("base_url: http://127.0.0.1:9/bare"))
        .stdout(predicate::str::contains("gateway-token").not());
}

#[test]
fn unknown_profile_with_json_is_one_object_that_lists_the_known_profiles() {
    let home = tempfile::tempdir().expect("home");
    let repository = tempfile::tempdir().expect("repository");

    let output = rune(home.path())
        .args([
            "--json",
            "run",
            "nope@claude",
            "Review this repository",
            "--repo",
            repository.path().to_str().expect("repository path"),
            "--dry-run",
        ])
        .output()
        .expect("run output");
    assert_eq!(output.status.code(), Some(125));
    let result: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("one JSON object");
    assert_eq!(result["ok"], false);
    assert_eq!(result["kind"], "configuration_error");
    assert_eq!(result["exit_code"], 125);
    assert!(
        result["details"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("profiles: grok, sol")),
        "{result}"
    );
    assert_eq!(
        result["details"]["profiles"],
        serde_json::json!(["grok", "sol"])
    );
}

#[test]
fn a_usage_error_under_json_is_one_object_with_the_runners_exit_code() {
    let home = tempfile::tempdir().expect("home");
    for (label, args) in [
        (
            "bad mode",
            vec!["--json", "run", "sol@claude", "x", "--mode", "bogus"],
        ),
        (
            "dry-run with check",
            vec!["--json", "run", "sol@claude", "x", "--dry-run", "--check"],
        ),
        ("missing tool", vec!["--json", "run"]),
        (
            "json after the subcommand",
            vec!["run", "sol@claude", "x", "--json", "--mode", "bogus"],
        ),
    ] {
        let output = rune(home.path()).args(&args).output().expect("run output");
        assert_eq!(output.status.code(), Some(125), "{label}");
        let result: serde_json::Value =
            serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
                panic!(
                    "{label}: stdout is not one JSON object ({error}): {}",
                    String::from_utf8_lossy(&output.stdout)
                )
            });
        assert_eq!(result["ok"], false, "{label}");
        assert_eq!(result["kind"], "configuration_error", "{label}");
        assert!(
            result["details"]["message"]
                .as_str()
                .is_some_and(|message| !message.is_empty()),
            "{label}: {result}"
        );
    }
}

#[test]
fn help_keeps_its_own_output_under_json() {
    let home = tempfile::tempdir().expect("home");
    rune(home.path())
        .args(["--json", "run", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--dry-run"))
        .stdout(predicate::str::contains("configuration_error").not());
}

#[cfg(unix)]
#[test]
fn dry_run_of_a_prompt_in_argv_prints_the_placeholder() {
    let home = tempfile::tempdir().expect("home");
    let state = tempfile::tempdir().expect("state");
    let repository = jj_repository(home.path());

    rune_isolated(home.path(), state.path())
        .args([
            "run",
            "agy",
            "Review this repository",
            "--repo",
            repository.path().to_str().expect("repository path"),
            "--dry-run",
            "--mode",
            "workspace-write",
        ])
        .assert()
        .success()
        // The read instruction comes first, then the prompt placeholder.
        .stdout(predicate::str::contains(
            "--print Read files with your file tools",
        ))
        .stdout(predicate::str::contains("<prompt> --output-format json"))
        .stdout(predicate::str::contains("--log-file <scratch>/agy.log"))
        .stdout(predicate::str::contains("stdin: none"))
        .stdout(predicate::str::contains("Review this repository").not());
}

#[cfg(unix)]
#[test]
fn clean_grok_run_starts_without_an_authentication_file() {
    // The temporary home has no ~/.grok/auth.json: the route authenticates
    // through its environment, and the clean run starts anyway.
    let home = tempfile::tempdir().expect("home");
    let repository = tempfile::tempdir().expect("repository");
    let provider = executable_provider(
        home.path(),
        "fake-grok",
        "#!/bin/sh\nprintf '%s\\n' '{\"text\":\"ok\"}'\n",
    );

    rune(home.path())
        .args([
            "run",
            "grok",
            "Review this repository",
            "--repo",
            repository.path().to_str().expect("repository path"),
            "--binary",
            provider.to_str().expect("provider path"),
            "--clean",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("ok"));
}

#[cfg(unix)]
#[test]
fn workspace_write_run_starts_claude_with_the_shell_in_the_sandbox() {
    let home = tempfile::tempdir().expect("home");
    let state = tempfile::tempdir().expect("state");
    let repository = jj_repository(home.path());
    let provider = executable_provider(
        home.path(),
        "fake-claude",
        r#"#!/bin/sh
printf '%s\n' "$@" > "$(dirname "$0")/argv.txt"
printf '{"type":"result","subtype":"success","is_error":false,"result":"built"}\n'
"#,
    );

    rune_isolated(home.path(), state.path())
        .args([
            "run",
            "sol@claude",
            "Build this repository",
            "--repo",
            repository.path().to_str().expect("repository path"),
            "--binary",
            provider.to_str().expect("provider path"),
            "--mode",
            "workspace-write",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("built"));

    let recorded = std::fs::read_to_string(home.path().join("argv.txt")).expect("recorded argv");
    let argv: Vec<&str> = recorded.lines().collect();
    let allowed = argv
        .windows(2)
        .find(|pair| pair[0] == "--allowedTools")
        .map(|pair| pair[1])
        .expect("an --allowedTools value");
    assert!(allowed.ends_with(",NotebookEdit"), "argv: {argv:?}");
    assert!(
        !allowed.split(',').any(|tool| tool == "Bash"),
        "Bash is allowed through the sandbox alone: {argv:?}"
    );
    let settings = argv
        .windows(2)
        .find(|pair| pair[0] == "--settings")
        .map(|pair| pair[1])
        .expect("one --settings value");
    let settings: serde_json::Value = serde_json::from_str(settings).expect("settings JSON");
    assert_eq!(settings["sandbox"]["enabled"], true);
    assert_eq!(settings["sandbox"]["failIfUnavailable"], true);
    assert_eq!(settings["sandbox"]["autoAllowBashIfSandboxed"], true);
    assert_eq!(settings["sandbox"]["allowUnsandboxedCommands"], false);
    assert_eq!(argv.iter().filter(|part| **part == "--settings").count(), 1);
}

#[cfg(unix)]
#[test]
fn failure_output_never_shows_a_credential_value() {
    let home = tempfile::tempdir().expect("home");
    let repository = tempfile::tempdir().expect("repository");
    let provider = executable_provider(
        home.path(),
        "fake-claude",
        r#"#!/bin/sh
printf 'route %s inherited %s\n' "$ANTHROPIC_AUTH_TOKEN" "$INHERITED_API_KEY"
printf 'route %s inherited %s\n' "$ANTHROPIC_AUTH_TOKEN" "$INHERITED_API_KEY" >&2
exit 1
"#,
    );
    let repo = repository.path().to_str().expect("repository path");
    let binary = provider.to_str().expect("provider path");

    for json in [false, true] {
        let mut command = rune(home.path());
        command.env("INHERITED_API_KEY", "fake-inherited-secret");
        if json {
            command.arg("--json");
        }
        let output = command
            .args([
                "run",
                "sol@claude",
                "Review",
                "--repo",
                repo,
                "--binary",
                binary,
            ])
            .output()
            .expect("run output");
        assert_eq!(output.status.code(), Some(1));
        let printed = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(!printed.contains("test-token"), "{printed}");
        assert!(!printed.contains("fake-inherited-secret"), "{printed}");
        assert!(
            printed.contains("route <redacted> inherited <redacted>"),
            "{printed}"
        );
    }
}

#[test]
fn dry_run_never_shows_a_credential_inside_a_structured_value() {
    let home = tempfile::tempdir().expect("home");
    let repository = tempfile::tempdir().expect("repository");
    let config_dir = home.path().join(".config/rune");
    std::fs::create_dir_all(&config_dir).expect("config directory");
    std::fs::write(
        config_dir.join("config.yaml"),
        concat!(
            "launch:\n  profiles:\n    claude:\n      secretive:\n        args:\n",
            "          - '--settings'\n",
            "          - '{\"env\":{\"MY_TOKEN\":\"fake-settings-secret\"},\"apiKeyHelper\":\"echo fake-helper-secret\",\"hooks\":{\"PreToolUse\":[{\"command\":\"fake-hook-secret\"}]}}'\n",
            "    codex:\n      secretive:\n        args:\n",
            "          - '-c'\n          - 'http_headers.Authorization=\"Bearer fake-header-secret\"'\n",
            "          - '-c'\n          - 'experimental_bearer_token=\"fake-bearer-secret\"'\n",
            "          - '-c'\n          - 'mcp_servers.x.env.TOKEN=\"fake-mcp-secret\"'\n",
        ),
    )
    .expect("config");
    let repo = repository.path().to_str().expect("repository path");

    for route in ["secretive@claude", "secretive@codex"] {
        for json in [false, true] {
            let mut command = rune(home.path());
            if json {
                command.arg("--json");
            }
            let output = command
                .args(["run", route, "Review", "--repo", repo, "--dry-run"])
                .output()
                .expect("run output");
            let printed = format!(
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(output.status.success(), "{printed}");
            for secret in [
                "fake-settings-secret",
                "fake-helper-secret",
                "fake-hook-secret",
                "fake-header-secret",
                "fake-bearer-secret",
                "fake-mcp-secret",
            ] {
                assert!(
                    !printed.contains(secret),
                    "{route} json={json} leaked {secret}: {printed}"
                );
            }
        }
    }
}

#[cfg(unix)]
#[test]
fn route_credential_or_settings_endpoint_withholds_the_inherited_family_keys() {
    let home = tempfile::tempdir().expect("home");
    let repository = tempfile::tempdir().expect("repository");
    let provider = env_recording_provider(home.path(), "fake-claude");
    let config_dir = home.path().join(".config/rune");
    std::fs::create_dir_all(&config_dir).expect("config directory");
    std::fs::write(
        config_dir.join("config.yaml"),
        concat!(
            "launch:\n  profiles:\n    claude:\n",
            "      tokened:\n        env:\n          ANTHROPIC_AUTH_TOKEN: fake-route-secret\n",
            "      settled:\n        args:\n          - '--settings'\n",
            "          - '{\"env\":{\"ANTHROPIC_BASE_URL\":\"http://127.0.0.1:9/settings\"}}'\n",
        ),
    )
    .expect("config");
    let repo = repository.path().to_str().expect("repository path");
    let binary = provider.to_str().expect("provider path");

    // A route credential: the inherited endpoint and the sibling credential leave.
    rune(home.path())
        .env("ANTHROPIC_BASE_URL", "http://127.0.0.1:9/gateway")
        .env("ANTHROPIC_API_KEY", "fake-inherited-secret")
        .args([
            "run",
            "tokened@claude",
            "Review",
            "--repo",
            repo,
            "--binary",
            binary,
        ])
        .assert()
        .success();
    let env = recorded_env(home.path());
    assert!(env.contains(&"ANTHROPIC_AUTH_TOKEN=fake-route-secret".to_string()));
    assert!(!has_key(&env, "ANTHROPIC_BASE_URL"), "{env:?}");
    assert!(!has_key(&env, "ANTHROPIC_API_KEY"), "{env:?}");

    // An endpoint in the profile's settings env counts as route-set.
    rune(home.path())
        .env("ANTHROPIC_AUTH_TOKEN", "fake-inherited-secret")
        .args([
            "run",
            "settled@claude",
            "Review",
            "--repo",
            repo,
            "--binary",
            binary,
        ])
        .assert()
        .success();
    let env = recorded_env(home.path());
    assert!(!has_key(&env, "ANTHROPIC_AUTH_TOKEN"), "{env:?}");
}

#[test]
fn dry_run_endpoint_follows_the_effective_child_environment() {
    let home = tempfile::tempdir().expect("home");
    let repository = tempfile::tempdir().expect("repository");
    let config_dir = home.path().join(".config/rune");
    std::fs::create_dir_all(&config_dir).expect("config directory");
    std::fs::write(
        config_dir.join("config.yaml"),
        "launch:\n  profiles:\n    claude:\n      tokened:\n        env:\n          ANTHROPIC_AUTH_TOKEN: fake-route-secret\n",
    )
    .expect("config");
    let repo = repository.path().to_str().expect("repository path");

    // A retained inherited endpoint is the one plain claude reaches.
    rune(home.path())
        .env("ANTHROPIC_BASE_URL", "http://127.0.0.1:9/gateway")
        .args(["run", "claude", "x", "--repo", repo, "--dry-run"])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "base_url: http://127.0.0.1:9/gateway",
        ));
    let output = rune(home.path())
        .env("ANTHROPIC_BASE_URL", "http://127.0.0.1:9/gateway")
        .args(["--json", "run", "claude", "x", "--repo", repo, "--dry-run"])
        .output()
        .expect("run output");
    let result: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("one JSON object");
    assert_eq!(result["base_url"], "http://127.0.0.1:9/gateway");

    // A withheld inherited endpoint is not.
    rune(home.path())
        .env("ANTHROPIC_BASE_URL", "http://127.0.0.1:9/gateway")
        .args(["run", "tokened@claude", "x", "--repo", repo, "--dry-run"])
        .assert()
        .success()
        .stdout(predicate::str::contains("base_url: <none>"))
        .stdout(predicate::str::contains("fake-route-secret").not());

    // Codex and grok read their own keys.
    rune(home.path())
        .env("OPENAI_BASE_URL", "http://127.0.0.1:9/openai")
        .args(["run", "codex", "x", "--repo", repo, "--dry-run"])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "base_url: http://127.0.0.1:9/openai",
        ));
    rune(home.path())
        .env("GROK_MODELS_BASE_URL", "http://127.0.0.1:9/grok")
        .args(["run", "grok", "x", "--repo", repo, "--dry-run"])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "base_url: http://127.0.0.1:9/grok",
        ));

    // The launch dry run shows the same endpoint.
    rune(home.path())
        .env("ANTHROPIC_BASE_URL", "http://127.0.0.1:9/gateway")
        .args(["launch", "claude", "--dry-run"])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "base_url: http://127.0.0.1:9/gateway",
        ));
}

#[cfg(unix)]
#[test]
fn codex_harness_errors_stay_apart_from_the_stream_tails() {
    let home = tempfile::tempdir().expect("home");
    let repository = tempfile::tempdir().expect("repository");
    let provider = executable_provider(
        home.path(),
        "fake-codex",
        r#"#!/bin/sh
printf '%s\n' '{"type":"error","message":"You have hit your usage limit."}'
printf 'a cache warning\n' >&2
exit 1
"#,
    );
    let repo = repository.path().to_str().expect("repository path");
    let binary = provider.to_str().expect("provider path");

    let output = rune(home.path())
        .args([
            "--json", "run", "codex", "Review", "--repo", repo, "--binary", binary,
        ])
        .output()
        .expect("run output");
    assert_eq!(output.status.code(), Some(1));
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).expect("run JSON");
    assert_eq!(result["kind"], "exit");
    assert_eq!(
        result["details"]["harness_errors"],
        serde_json::json!(["You have hit your usage limit."])
    );
    assert_eq!(result["details"]["stderr_tail"], "a cache warning");
    assert!(
        result["details"]["stdout_tail"]
            .as_str()
            .is_some_and(|tail| tail.starts_with("{\"type\":\"error\"")),
        "{result}"
    );

    rune(home.path())
        .args(["run", "codex", "Review", "--repo", repo, "--binary", binary])
        .assert()
        .code(1)
        .stderr(predicate::str::contains(
            "harness errors:\n  You have hit your usage limit.",
        ))
        .stderr(predicate::str::contains("stderr tail:\n  a cache warning"));
}

#[test]
fn dry_run_endpoint_prefers_the_settings_env_over_the_process_env() {
    let home = tempfile::tempdir().expect("home");
    let repository = tempfile::tempdir().expect("repository");
    let config_dir = home.path().join(".config/rune");
    std::fs::create_dir_all(&config_dir).expect("config directory");
    std::fs::write(
        config_dir.join("config.yaml"),
        concat!(
            "launch:\n  profiles:\n    claude:\n      settled:\n        env:\n",
            "          ANTHROPIC_BASE_URL: http://127.0.0.1:9/process\n",
            "        args:\n          - '--settings'\n",
            "          - '{\"env\":{\"ANTHROPIC_BASE_URL\":\"http://127.0.0.1:9/settings\"}}'\n",
        ),
    )
    .expect("config");
    let repo = repository.path().to_str().expect("repository path");

    rune(home.path())
        .args(["run", "settled@claude", "x", "--repo", repo, "--dry-run"])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "base_url: http://127.0.0.1:9/settings",
        ));
    rune(home.path())
        .args(["launch", "settled@claude", "--dry-run"])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "base_url: http://127.0.0.1:9/settings",
        ));
}

#[test]
fn dry_run_endpoint_prefers_the_settings_env_over_a_middleware_endpoint() {
    let home = tempfile::tempdir().expect("home");
    let repository = tempfile::tempdir().expect("repository");
    let config_dir = home.path().join(".config/rune");
    std::fs::create_dir_all(&config_dir).expect("config directory");
    std::fs::write(
        config_dir.join("config.yaml"),
        concat!(
            "launch:\n  profiles:\n    claude:\n      piped:\n        with:\n          - pxpipe\n",
            "        args:\n          - '--settings'\n",
            "          - '{\"env\":{\"ANTHROPIC_BASE_URL\":\"http://127.0.0.1:9/settings\"}}'\n",
        ),
    )
    .expect("config");
    let repo = repository.path().to_str().expect("repository path");

    // Claude applies the settings env inside its own process, over the
    // middleware endpoint the process env carries.
    rune(home.path())
        .args(["run", "piped@claude", "x", "--repo", repo, "--dry-run"])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "base_url: http://127.0.0.1:9/settings",
        ));
    rune(home.path())
        .args(["launch", "piped@claude", "--dry-run"])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "base_url: http://127.0.0.1:9/settings",
        ));
}

#[cfg(unix)]
#[test]
fn failure_tails_hide_a_header_value_and_a_bearer_token_quoted_alone() {
    let home = tempfile::tempdir().expect("home");
    let repository = tempfile::tempdir().expect("repository");
    let config_dir = home.path().join(".config/rune");
    std::fs::create_dir_all(&config_dir).expect("config directory");
    std::fs::write(
        config_dir.join("config.yaml"),
        concat!(
            "launch:\n  profiles:\n    claude:\n      headed:\n        env:\n",
            "          ANTHROPIC_CUSTOM_HEADERS: 'Authorization: Bearer fake-bearer-token'\n",
            "          ANTHROPIC_AUTH_TOKEN: 'fake token with spaces'\n",
        ),
    )
    .expect("config");
    let provider = executable_provider(
        home.path(),
        "fake-claude",
        r"#!/bin/sh
printf 'token fake-bearer-token refused\n'
printf 'auth=fake token with spaces refused\n' >&2
exit 1
",
    );
    let repo = repository.path().to_str().expect("repository path");
    let binary = provider.to_str().expect("provider path");

    let output = rune(home.path())
        .args([
            "--json",
            "run",
            "headed@claude",
            "Review",
            "--repo",
            repo,
            "--binary",
            binary,
        ])
        .output()
        .expect("run output");
    assert_eq!(output.status.code(), Some(1));
    let printed = String::from_utf8_lossy(&output.stdout);
    assert!(!printed.contains("fake-bearer-token"), "{printed}");
    assert!(!printed.contains("with spaces"), "{printed}");
    assert!(printed.contains("token <redacted> refused"), "{printed}");
    assert!(printed.contains("auth=<redacted> refused"), "{printed}");
}

#[cfg(unix)]
#[test]
fn a_forwarded_sigterm_ends_the_run_promptly_when_a_setsid_descendant_holds_the_pipes() {
    use std::time::{Duration, Instant};

    let home = tempfile::tempdir().expect("home");
    let repository = tempfile::tempdir().expect("repository");
    let config_dir = home.path().join(".config/rune");
    std::fs::create_dir_all(&config_dir).expect("config directory");
    std::fs::write(
        config_dir.join("config.yaml"),
        concat!(
            "launch:\n  profiles:\n    claude:\n      boxed:\n        env:\n",
            "          ANTHROPIC_BASE_URL: https://api.example.test\n",
        ),
    )
    .expect("config");
    // The harness reports the proxy's block, then a descendant in its own
    // session keeps every pipe open past the run, and the harness waits.
    // The marker tells the test the harness is up, so the signal reaches
    // a run that is supervising it.
    let marker = home.path().join("harness-started");
    let provider = executable_provider(
        home.path(),
        "fake-claude",
        &format!(
            r#"#!/bin/sh
printf 'API Error: 403 {{"error":"Connection blocked by network allowlist","url":"https://api.example.test/v1/messages"}}\n'
if command -v setsid >/dev/null 2>&1; then setsid sleep 10 &
elif command -v python3 >/dev/null 2>&1; then python3 -c 'import os, time; os.setsid(); time.sleep(10)' &
else perl -e 'use POSIX; setsid(); sleep 10' & fi
sleep 0.2
touch '{}'
sleep 10
"#,
            marker.display()
        ),
    );
    let repo = repository.path().to_str().expect("repository path");
    let binary = provider.to_str().expect("provider path");

    let started = Instant::now();
    let child = support::rune_process()
        .env("HOME", home.path())
        .env("CLIPROXY_API_KEY", "test-token")
        .args([
            "--json",
            "run",
            "boxed@claude",
            "Review",
            "--repo",
            repo,
            "--binary",
            binary,
        ])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("rune spawns");
    while !marker.exists() {
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the harness never started"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
    let delivered = std::process::Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .status()
        .expect("kill runs");
    assert!(delivered.success(), "kill failed");
    let output = child.wait_with_output().expect("rune output");
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_secs(8),
        "the survivor held the run for {elapsed:?}"
    );
    let printed = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        output.status.code(),
        Some(143),
        "status {:?} after {elapsed:?}\nstdout: {printed}\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    let json: serde_json::Value = serde_json::from_str(printed.trim()).expect("json result");
    assert_eq!(json["kind"], "signal", "{printed}");
    assert!(
        json["details"]["harness_errors"]
            .as_array()
            .is_some_and(|errors| errors.iter().any(|error| {
                error
                    .as_str()
                    .is_some_and(|error| error.contains("network allowlist"))
            })),
        "{printed}"
    );
    let hint = json["hint"].as_str().expect("hint");
    assert!(hint.contains("api.example.test"), "{printed}");
    assert!(hint.contains("allowlist"), "{printed}");
}

#[cfg(unix)]
#[test]
fn a_signal_during_the_drain_reports_the_stop_instead_of_a_cut_answer() {
    use std::time::{Duration, Instant};

    let home = tempfile::tempdir().expect("home");
    let repository = tempfile::tempdir().expect("repository");
    let config_dir = home.path().join(".config/rune");
    std::fs::create_dir_all(&config_dir).expect("config directory");
    std::fs::write(
        config_dir.join("config.yaml"),
        concat!(
            "launch:\n  profiles:\n    claude:\n      boxed:\n        env:\n",
            "          ANTHROPIC_BASE_URL: https://api.example.test\n",
        ),
    )
    .expect("config");
    // The leader exits 0 at once while a group member holds stdout and
    // keeps writing. The member touches the marker after the leader is
    // gone, so the signal reaches a run that is draining, not supervising.
    let marker = home.path().join("leader-gone");
    let provider = executable_provider(
        home.path(),
        "fake-claude",
        &format!(
            r"#!/bin/sh
printf 'partial answer sk-fake-drain-secret'
(sleep 0.3; touch '{}'; sleep 10; printf 'the rest') &
exit 0
",
            marker.display()
        ),
    );
    let repo = repository.path().to_str().expect("repository path");
    let binary = provider.to_str().expect("provider path");

    let started = Instant::now();
    let child = support::rune_process()
        .env("HOME", home.path())
        .env("CLIPROXY_API_KEY", "sk-fake-drain-secret")
        .args([
            "--json",
            "run",
            "boxed@claude",
            "Review",
            "--repo",
            repo,
            "--binary",
            binary,
        ])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("rune spawns");
    while !marker.exists() {
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the leader never exited"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
    let delivered = std::process::Command::new("kill")
        .args(["-INT", &child.id().to_string()])
        .status()
        .expect("kill runs");
    assert!(delivered.success(), "kill failed");
    let output = child.wait_with_output().expect("rune output");
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_secs(8),
        "the member held the run for {elapsed:?}"
    );
    let printed = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        output.status.code(),
        Some(130),
        "status {:?} after {elapsed:?}\nstdout: {printed}\nstderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    let json: serde_json::Value = serde_json::from_str(printed.trim()).expect("json result");
    assert_eq!(json["kind"], "signal", "{printed}");
    assert_eq!(json["details"]["signal"], 2, "{printed}");
    let tail = json["details"]["stdout_tail"]
        .as_str()
        .expect("stdout tail");
    assert!(tail.contains("partial answer"), "{printed}");
    assert!(!tail.contains("the rest"), "{printed}");
    assert!(!printed.contains("sk-fake-drain-secret"), "{printed}");
}

#[test]
fn dry_run_prints_a_model_name_that_equals_a_credential_value() {
    let home = tempfile::tempdir().expect("home");
    let repository = tempfile::tempdir().expect("repository");
    let config_dir = home.path().join(".config/rune");
    std::fs::create_dir_all(&config_dir).expect("config directory");
    std::fs::write(
        config_dir.join("config.yaml"),
        concat!(
            "launch:\n  profiles:\n    claude:\n      local:\n        env:\n",
            "          ANTHROPIC_AUTH_TOKEN: ollama\n",
            "          ANTHROPIC_BASE_URL: http://127.0.0.1:11434\n",
            "        args:\n          - '--name'\n          - 'ollama-review'\n",
        ),
    )
    .expect("config");
    let repo = repository.path().to_str().expect("repository path");

    rune(home.path())
        .args([
            "run",
            "local@claude",
            "x",
            "--repo",
            repo,
            "--dry-run",
            "--model",
            "qwen3-ollama:30b",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("--model qwen3-ollama:30b"))
        .stdout(predicate::str::contains("ANTHROPIC_AUTH_TOKEN=<redacted>"))
        .stdout(predicate::str::contains("ANTHROPIC_AUTH_TOKEN=ollama").not());
}

#[test]
fn launch_dry_run_json_is_the_runners_plan_object() {
    let home = tempfile::tempdir().expect("home");
    let repository = tempfile::tempdir().expect("repository");
    let repo = repository.path().to_str().expect("repository path");

    let launched = rune(home.path())
        .args(["--json", "launch", "sol@claude", "--dry-run"])
        .output()
        .expect("launch output");
    assert!(
        launched.status.success(),
        "{}",
        String::from_utf8_lossy(&launched.stderr)
    );
    let plan: serde_json::Value =
        serde_json::from_slice(&launched.stdout).expect("one JSON object");
    assert_eq!(plan["ok"], true);
    assert_eq!(plan["kind"], "dry_run");
    assert_eq!(plan["tool"], "claude");
    assert_eq!(plan["model"], "sol");
    assert_eq!(plan["model_id"], "gpt-5.6-sol");
    assert_eq!(plan["argv"][0], "claude");
    assert_eq!(plan["env"]["ANTHROPIC_AUTH_TOKEN"], "<redacted>");
    assert_eq!(plan["base_url"], "http://127.0.0.1:8317");
    assert!(plan["env_removed"].is_array(), "{plan}");
    assert!(plan["wrap"].is_array(), "{plan}");
    assert!(plan["pre"].is_array(), "{plan}");
    assert!(
        !launched
            .stdout
            .windows(10)
            .any(|window| window == b"test-token")
    );

    let ran = rune(home.path())
        .args([
            "--json",
            "run",
            "sol@claude",
            "x",
            "--repo",
            repo,
            "--dry-run",
        ])
        .output()
        .expect("run output");
    let runner: serde_json::Value = serde_json::from_slice(&ran.stdout).expect("one JSON object");
    for field in [
        "kind",
        "tool",
        "model",
        "model_id",
        "model_context",
        "model_source",
        "base_url",
        "env",
        "env_removed",
        "inherited_withheld",
        "pre",
    ] {
        assert_eq!(plan[field], runner[field], "{field}");
    }
}

/// A fake agy that leaves an image and its bookkeeping in the data
/// directory the runner names, then answers with the conversation id.
#[cfg(unix)]
const FAKE_AGY_WITH_ARTIFACTS: &str = r#"#!/bin/sh
folder="$ANTIGRAVITY_EXECUTABLE_DATA_DIR/brain/conv-1"
mkdir -p "$folder/scratch" "$folder/.system_generated" "$folder/.user_uploaded"
printf 'jpeg' > "$folder/rune_icon.jpg"
printf '{}' > "$folder/rune_icon.jpg.metadata.json"
printf 'x' > "$folder/scratch/notes.txt"
printf 'x' > "$folder/.system_generated/plan.md"
printf 'x' > "$folder/.user_uploaded/in.png"
printf '%s\n' '{"response":"drawn","conversation_id":"conv-1"}'
"#;

/// Run the fake agy against `data` as its data directory, in
/// workspace-write mode (the one agy takes) on a jj repository. The state
/// directory is pinned to `state` so no test touches the real one.
#[cfg(unix)]
fn run_fake_agy(
    home: &std::path::Path,
    data: &std::path::Path,
    state: &std::path::Path,
    json: bool,
    extra: &[&str],
) -> std::process::Output {
    let repository = jj_repository(home);
    let provider = executable_provider(home, "fake-agy", FAKE_AGY_WITH_ARTIFACTS);
    let mut command = rune_isolated(home, state);
    command.env("ANTIGRAVITY_EXECUTABLE_DATA_DIR", data);
    if json {
        command.arg("--json");
    }
    command.args([
        "run",
        "agy",
        "Draw an icon",
        "--repo",
        repository.path().to_str().expect("repository path"),
        "--binary",
        provider.to_str().expect("provider path"),
        "--mode",
        "workspace-write",
    ]);
    command.args(extra);
    command.output().expect("run output")
}

#[cfg(unix)]
fn artifacts_of(output: &std::process::Output) -> Vec<String> {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).expect("run JSON");
    result["artifacts"]
        .as_array()
        .expect("artifacts array")
        .iter()
        .map(|value| value.as_str().expect("artifact path").to_string())
        .collect()
}

#[cfg(unix)]
fn canonical(path: &std::path::Path) -> String {
    rune::folders::canonicalize(path)
        .expect("canonical path")
        .to_string_lossy()
        .into_owned()
}

#[cfg(unix)]
#[test]
fn agy_run_reports_the_image_it_drew_and_skips_the_bookkeeping() {
    let home = tempfile::tempdir().expect("home");
    let data = tempfile::tempdir().expect("data");
    let state = tempfile::tempdir().expect("state");

    let output = run_fake_agy(home.path(), data.path(), state.path(), true, &[]);

    let image = data.path().join("brain/conv-1/rune_icon.jpg");
    assert_eq!(artifacts_of(&output), [canonical(&image)]);
}

#[cfg(unix)]
#[test]
fn agy_run_prints_one_artifact_line_on_stderr_and_the_answer_on_stdout() {
    let home = tempfile::tempdir().expect("home");
    let data = tempfile::tempdir().expect("data");
    let state = tempfile::tempdir().expect("state");

    let output = run_fake_agy(home.path(), data.path(), state.path(), false, &[]);

    assert!(output.status.success());
    assert_eq!(String::from_utf8_lossy(&output.stdout), "drawn\n");
    let stderr = String::from_utf8_lossy(&output.stderr);
    let lines: Vec<&str> = stderr
        .lines()
        .filter(|line| line.starts_with("artifact: "))
        .collect();
    assert_eq!(lines.len(), 1, "{stderr}");
    assert!(
        lines[0].ends_with("/brain/conv-1/rune_icon.jpg"),
        "{stderr}"
    );
    assert!(!stderr.contains("metadata.json"), "{stderr}");
    assert!(!stderr.contains("scratch"), "{stderr}");
}

#[cfg(unix)]
#[test]
fn artifacts_dir_copies_the_image_and_never_overwrites_a_clash() {
    let home = tempfile::tempdir().expect("home");
    let data = tempfile::tempdir().expect("data");
    let state = tempfile::tempdir().expect("state");
    let out = tempfile::tempdir().expect("out");
    std::fs::write(out.path().join("rune_icon.jpg"), "first").expect("first file");

    let output = run_fake_agy(
        home.path(),
        data.path(),
        state.path(),
        true,
        &["--artifacts-dir", out.path().to_str().expect("out path")],
    );

    let copy = out.path().join("rune_icon-1.jpg");
    assert_eq!(artifacts_of(&output), [canonical(&copy)]);
    assert_eq!(std::fs::read_to_string(&copy).expect("copy"), "jpeg");
    assert_eq!(
        std::fs::read_to_string(out.path().join("rune_icon.jpg")).expect("first file"),
        "first"
    );
}

#[cfg(unix)]
#[test]
fn clean_agy_run_keeps_the_image_under_the_state_directory() {
    let home = tempfile::tempdir().expect("home");
    let data = tempfile::tempdir().expect("data");
    let state = tempfile::tempdir().expect("state");
    // The clean state bridges this fake token; nothing under the real home
    // is read.
    std::fs::write(data.path().join("antigravity-oauth-token"), "fake-token").expect("token");

    let output = run_fake_agy(home.path(), data.path(), state.path(), true, &["--clean"]);

    let kept = state.path().join("rune/artifacts/conv-1/rune_icon.jpg");
    assert_eq!(artifacts_of(&output), [canonical(&kept)]);
    assert_eq!(std::fs::read_to_string(&kept).expect("kept copy"), "jpeg");
    // The fake wrote into the clean root, which is gone, not into the source.
    assert!(!data.path().join("brain").exists());
}

#[cfg(unix)]
#[test]
fn grok_run_reports_no_artifacts() {
    let home = tempfile::tempdir().expect("home");
    let repository = tempfile::tempdir().expect("repository");
    let provider = executable_provider(
        home.path(),
        "fake-grok",
        "#!/bin/sh\nprintf '%s\\n' '{\"text\":\"ok\"}'\n",
    );

    let output = rune(home.path())
        .args([
            "--json",
            "run",
            "grok",
            "Review this repository",
            "--repo",
            repository.path().to_str().expect("repository path"),
            "--binary",
            provider.to_str().expect("provider path"),
        ])
        .output()
        .expect("run output");

    assert_eq!(artifacts_of(&output), Vec::<String>::new());
}

#[cfg(unix)]
#[test]
fn a_scratch_directory_the_runner_cannot_create_exits_125() {
    let home = tempfile::tempdir().expect("home");
    let repository = tempfile::tempdir().expect("repository");
    let marker = home.path().join("harness-started");
    let provider = marking_provider(home.path(), "fake-grok", "{\"text\":\"ok\"}");
    // The runner's own failure, before the harness starts: the scratch
    // directory for the prompt cannot be created under a TMPDIR that is
    // no directory.
    let output = rune(home.path())
        .env("TMPDIR", "/dev/null")
        .args([
            "--json",
            "run",
            "grok",
            "x",
            "--repo",
            repository.path().to_str().expect("repository path"),
            "--binary",
            provider.to_str().expect("provider path"),
        ])
        .output()
        .expect("run output");
    assert_eq!(output.status.code(), Some(125), "{output:?}");
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).expect("run JSON");
    assert_eq!(result["exit_code"], 125, "{result}");
    assert_eq!(result["ok"], false, "{result}");
    assert!(!marker.exists(), "the harness started");
}

#[cfg(unix)]
#[test]
fn dry_run_names_the_artifacts_destination() {
    let home = tempfile::tempdir().expect("home");
    let repository = jj_repository(home.path());
    let state = tempfile::tempdir().expect("state");
    let repo = repository.path().to_str().expect("repository path");

    rune_isolated(home.path(), state.path())
        .args([
            "run",
            "agy",
            "Draw an icon",
            "--repo",
            repo,
            "--dry-run",
            "--mode",
            "workspace-write",
            "--artifacts-dir",
            "out",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("artifacts_dir: out\n"));

    rune_isolated(home.path(), state.path())
        .args([
            "run",
            "agy",
            "Draw an icon",
            "--repo",
            repo,
            "--dry-run",
            "--mode",
            "workspace-write",
            "--clean",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains(format!(
            "artifacts_dir: {}/rune/artifacts/<conversation-id>\n",
            state.path().display()
        )));

    rune(home.path())
        .args([
            "run",
            "sol@claude",
            "Draw an icon",
            "--repo",
            repo,
            "--dry-run",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("artifacts_dir: none\n"));
}

/// A jj command under the test's home, with an identity so jj prints no
/// configuration warning. The test fails on a jj failure. It runs from the
/// home, not from cargo's directory: that directory is a jj workspace of
/// this checkout, and jj, finding no configuration for it under the test's
/// home, would write one there and leave a folder the test did not make.
#[cfg(unix)]
fn jj(home: &std::path::Path, args: &[&str]) -> String {
    let output = std::process::Command::new("jj")
        .env("HOME", home)
        .env("JJ_USER", "Test Runner")
        .env("JJ_EMAIL", "runner@example.test")
        .current_dir(home)
        .args(args)
        .output()
        .expect("jj runs");
    assert!(
        output.status.success(),
        "jj {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// A colocated jj repository (jj beside a git checkout, as `jj git init`
/// makes one by default) with one tracked file, `README.md`, in the
/// caller's working-copy change.
#[cfg(unix)]
fn jj_repository(home: &std::path::Path) -> tempfile::TempDir {
    jj_repository_with(home, &["git", "init"])
}

/// A jj repository without a git checkout.
#[cfg(unix)]
fn plain_jj_repository(home: &std::path::Path) -> tempfile::TempDir {
    jj_repository_with(home, &["--config", "git.colocate=false", "git", "init"])
}

#[cfg(unix)]
fn jj_repository_with(home: &std::path::Path, init: &[&str]) -> tempfile::TempDir {
    let repository = tempfile::tempdir().expect("repository");
    let path = repository.path().to_str().expect("repository path");
    let mut args = init.to_vec();
    args.push(path);
    jj(home, &args);
    std::fs::write(repository.path().join("README.md"), "base\n").expect("README");
    jj(home, &["-R", path, "util", "snapshot"]);
    repository
}

/// `rune` with its state directory pinned under `state`, so a run's
/// workspaces never touch the real one, and with a jj identity for the jj
/// commands the run makes.
#[cfg(unix)]
fn rune_isolated(home: &std::path::Path, state: &std::path::Path) -> Command {
    let mut command = rune(home);
    command
        .env("XDG_STATE_HOME", state)
        .env_remove("RUNE_STATE_DIR")
        .env("JJ_USER", "Test Runner")
        .env("JJ_EMAIL", "runner@example.test");
    command
}

/// The workspace folders left under the state directory, if any.
#[cfg(unix)]
fn leftover_workspaces(state: &std::path::Path) -> Vec<String> {
    let Ok(repositories) = std::fs::read_dir(state.join("rune/workspaces")) else {
        return Vec::new();
    };
    repositories
        .flatten()
        .flat_map(|repository| std::fs::read_dir(repository.path()).into_iter().flatten())
        .flatten()
        .map(|entry| entry.path().display().to_string())
        .collect()
}

/// The files one change touches, as `jj diff --summary` reports them:
/// the status letter and the file name.
#[cfg(unix)]
fn changed_files(home: &std::path::Path, repository: &str, change_id: &str) -> Vec<String> {
    jj(
        home,
        &["-R", repository, "diff", "-r", change_id, "--summary"],
    )
    .lines()
    .filter_map(|line| {
        let (status, path) = line.split_once(' ')?;
        let name = std::path::Path::new(path.trim()).file_name()?;
        Some(format!("{status} {}", name.to_string_lossy()))
    })
    .collect()
}

/// The names in `jj workspace list`, read through a template: jj 0.47
/// marks the current workspace in the plain output (`default (current):`).
#[cfg(unix)]
fn workspace_names(home: &std::path::Path, repository: &str) -> Vec<String> {
    jj(
        home,
        &[
            "-R",
            repository,
            "workspace",
            "list",
            "-T",
            "name ++ \"\\n\"",
        ],
    )
    .lines()
    .map(str::to_string)
    .collect()
}

/// Every visible change id in the repository, in log order.
#[cfg(unix)]
fn change_ids(home: &std::path::Path, repository: &str) -> Vec<String> {
    jj(
        home,
        &[
            "-R",
            repository,
            "log",
            "-r",
            "all()",
            "--no-graph",
            "-T",
            "change_id ++ \"\\n\"",
        ],
    )
    .lines()
    .map(str::to_string)
    .collect()
}

/// A fake harness that edits one file, creates another, and records the
/// directory it worked in beside itself.
#[cfg(unix)]
const FAKE_EDITOR: &str = r#"#!/bin/sh
pwd -P > "$(dirname "$0")/cwd.txt"
printf 'edited\n' > README.md
printf 'new\n' > NEW.md
printf '{"type":"result","subtype":"success","is_error":false,"result":"done"}\n'
"#;

#[cfg(unix)]
#[test]
fn workspace_write_run_edits_its_own_change_and_leaves_the_checkout_alone() {
    let home = tempfile::tempdir().expect("home");
    let state = tempfile::tempdir().expect("state");
    let repository = jj_repository(home.path());
    let repo = repository.path().to_str().expect("repository path");
    let provider = executable_provider(home.path(), "fake-claude", FAKE_EDITOR);
    let parent = change_ids(home.path(), repo);

    let output = rune_isolated(home.path(), state.path())
        .args([
            "--json",
            "run",
            "sol@claude",
            "Edit the README",
            "--repo",
            repo,
            "--binary",
            provider.to_str().expect("provider path"),
            "--mode",
            "workspace-write",
            "--session-name",
            "council/sol",
        ])
        .output()
        .expect("run output");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).expect("run JSON");
    assert_eq!(result["text"], "done");
    assert_eq!(result["workspace"]["kept"], true, "{result}");
    assert_eq!(result["workspace"]["conflicted"], false, "{result}");
    assert_eq!(result["workspace"]["colocated"], false, "{result}");
    let change_id = result["workspace"]["change_id"]
        .as_str()
        .expect("change id")
        .to_string();
    let name = result["workspace"]["name"].as_str().expect("name");
    assert!(name.starts_with("run-"), "{result}");
    // The run's change is the one addition: the copy it started from is gone.
    let after = change_ids(home.path(), repo);
    assert_eq!(after.len(), parent.len() + 1, "{after:?}");
    assert!(after.contains(&change_id), "{after:?}");

    // The caller's checkout is untouched.
    assert_eq!(
        std::fs::read_to_string(repository.path().join("README.md")).expect("README"),
        "base\n"
    );
    assert!(!repository.path().join("NEW.md").exists());

    // The harness worked under the state directory, which holds nothing now.
    let cwd = std::fs::read_to_string(home.path().join("cwd.txt")).expect("recorded cwd");
    assert!(
        cwd.contains("/rune/workspaces/"),
        "the harness ran in {cwd}"
    );
    assert!(!std::path::Path::new(cwd.trim()).exists(), "{cwd} remains");
    assert_eq!(workspace_names(home.path(), repo), ["default"]);

    // One change holds both edits, named after the route and the session,
    // as a child of the caller's working-copy change.
    let mut changed = changed_files(home.path(), repo, &change_id);
    changed.sort();
    assert_eq!(changed, ["A NEW.md", "M README.md"]);
    let description = jj(
        home.path(),
        &[
            "-R",
            repo,
            "log",
            "-r",
            &change_id,
            "--no-graph",
            "-T",
            "description",
        ],
    );
    assert!(description.contains("sol@claude"), "{description}");
    assert!(description.contains("council/sol"), "{description}");
    let parents = jj(
        home.path(),
        &[
            "-R",
            repo,
            "log",
            "-r",
            &format!("{change_id}-"),
            "--no-graph",
            "-T",
            "change_id ++ \"\\n\"",
        ],
    );
    assert_eq!(parents.trim(), parent[0], "{parents}");
}

#[cfg(unix)]
#[test]
fn workspace_write_run_that_changes_nothing_leaves_no_trace() {
    let home = tempfile::tempdir().expect("home");
    let state = tempfile::tempdir().expect("state");
    // A jj repository without git: the workspace is no git worktree.
    let repository = plain_jj_repository(home.path());
    assert!(!repository.path().join(".git").exists());
    let repo = repository.path().to_str().expect("repository path");
    let provider = executable_provider(
        home.path(),
        "fake-claude",
        "#!/bin/sh\nprintf '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"looked only\"}\\n'\n",
    );
    let before = change_ids(home.path(), repo);

    let output = rune_isolated(home.path(), state.path())
        .args([
            "--json",
            "run",
            "sol@claude",
            "Look around",
            "--repo",
            repo,
            "--binary",
            provider.to_str().expect("provider path"),
            "--mode",
            "workspace-write",
        ])
        .output()
        .expect("run output");
    assert!(output.status.success());
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).expect("run JSON");
    assert_eq!(result["workspace"]["kept"], false, "{result}");
    assert!(result["workspace"]["change_id"].is_string(), "{result}");

    assert_eq!(change_ids(home.path(), repo), before);
    assert_eq!(workspace_names(home.path(), repo), ["default"]);
    assert_eq!(leftover_workspaces(state.path()), Vec::<String>::new());

    rune_isolated(home.path(), state.path())
        .args([
            "run",
            "sol@claude",
            "Look around",
            "--repo",
            repo,
            "--binary",
            provider.to_str().expect("provider path"),
            "--mode",
            "workspace-write",
        ])
        .assert()
        .success()
        .stdout("looked only\n")
        .stderr(predicate::str::contains("workspace: no file changed"));
}

#[cfg(unix)]
#[test]
fn timed_out_workspace_write_run_keeps_its_partial_edit() {
    let home = tempfile::tempdir().expect("home");
    let state = tempfile::tempdir().expect("state");
    let repository = jj_repository(home.path());
    let repo = repository.path().to_str().expect("repository path");
    let provider = executable_provider(
        home.path(),
        "fake-claude",
        "#!/bin/sh\nprintf 'partial\\n' > partial.md\nprintf 'working'\nsleep 5\n",
    );

    let output = rune_isolated(home.path(), state.path())
        .args([
            "--json",
            "run",
            "sol@claude",
            "Write partial.md",
            "--repo",
            repo,
            "--binary",
            provider.to_str().expect("provider path"),
            "--mode",
            "workspace-write",
            "--timeout",
            "1s",
        ])
        .output()
        .expect("run output");
    assert_eq!(output.status.code(), Some(124));
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).expect("run JSON");
    assert_eq!(result["kind"], "timeout");
    assert_eq!(result["workspace"]["kept"], true, "{result}");
    let change_id = result["workspace"]["change_id"]
        .as_str()
        .expect("change id");
    assert_eq!(
        changed_files(home.path(), repo, change_id),
        ["A partial.md"]
    );
    assert!(!repository.path().join("partial.md").exists());
    assert_eq!(workspace_names(home.path(), repo), ["default"]);
}

#[cfg(unix)]
#[test]
fn dry_run_of_a_workspace_write_route_names_the_workspace_and_the_parent() {
    let home = tempfile::tempdir().expect("home");
    let state = tempfile::tempdir().expect("state");
    let repository = jj_repository(home.path());
    let repo = repository.path().to_str().expect("repository path");
    let parent = change_ids(home.path(), repo);

    rune_isolated(home.path(), state.path())
        .args([
            "run",
            "sol@claude",
            "Edit the README",
            "--repo",
            repo,
            "--dry-run",
            "--mode",
            "workspace-write",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains(format!(
            "workspace: {}/rune/workspaces/",
            state.path().display()
        )))
        // The harness would start in the workspace, so the plan says so.
        .stdout(predicate::str::contains(format!(
            "repository: {}/rune/workspaces/",
            state.path().display()
        )))
        .stdout(predicate::str::contains(format!(
            "workspace_parent: {}\n",
            parent[0]
        )))
        .stdout(predicate::str::contains("workspace_colocate: false\n"));

    let output = rune_isolated(home.path(), state.path())
        .args([
            "--json",
            "run",
            "sol@claude",
            "Edit the README",
            "--repo",
            repo,
            "--dry-run",
            "--mode",
            "workspace-write",
        ])
        .output()
        .expect("run output");
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).expect("run JSON");
    assert_eq!(
        result["workspace"]["parent_change_id"], parent[0],
        "{result}"
    );
    assert_eq!(result["workspace"]["colocate"], false, "{result}");
    assert!(
        result["workspace"]["name"]
            .as_str()
            .is_some_and(|name| name.starts_with("run-")),
        "{result}"
    );

    assert_eq!(workspace_names(home.path(), repo), ["default"]);
    assert!(!state.path().join("rune/workspaces").exists());

    rune_isolated(home.path(), state.path())
        .args([
            "run",
            "sol@claude",
            "Look",
            "--repo",
            repo,
            "--dry-run",
            "--mode",
            "read-only",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("workspace: none\n"));
}

#[cfg(unix)]
#[test]
fn dry_run_of_a_subfolder_route_names_the_workspace_in_the_harness_argv() {
    let home = tempfile::tempdir().expect("home");
    let state = tempfile::tempdir().expect("state");
    let repository = jj_repository(home.path());
    let repo = repository.path().to_str().expect("repository path");
    // A harness that takes its folder as an argument gets the workspace
    // path there, at the subfolder that matches --repo.
    let subfolder = repository.path().join("crates");
    std::fs::create_dir_all(&subfolder).expect("subfolder");

    let output = rune_isolated(home.path(), state.path())
        .args([
            "--json",
            "run",
            "codex",
            "Edit the crate",
            "--repo",
            subfolder.to_str().expect("subfolder path"),
            "--dry-run",
            "--mode",
            "workspace-write",
        ])
        .output()
        .expect("run output");
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).expect("run JSON");
    let argv: Vec<&str> = result["argv"]
        .as_array()
        .expect("argv array")
        .iter()
        .filter_map(serde_json::Value::as_str)
        .collect();
    let cwd = argv
        .windows(2)
        .find(|pair| pair[0] == "-C")
        .map(|pair| pair[1])
        .expect("a -C value");
    assert!(
        cwd.contains("/rune/workspaces/") && cwd.ends_with("/crates"),
        "{argv:?}"
    );
    assert!(!cwd.starts_with(repo), "{argv:?}");
    assert_eq!(result["repository"], cwd, "{result}");
    assert!(!state.path().join("rune/workspaces").exists());
}

#[cfg(unix)]
#[test]
fn git_repository_without_jj_is_colocated_before_an_isolated_run() {
    let home = tempfile::tempdir().expect("home");
    let state = tempfile::tempdir().expect("state");
    let repository = tempfile::tempdir().expect("repository");
    let repo = repository.path().to_str().expect("repository path");
    for args in [
        vec!["init", "-q", repo],
        vec!["-C", repo, "commit", "-q", "--allow-empty", "-m", "base"],
    ] {
        let status = std::process::Command::new("git")
            .env("HOME", home.path())
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.test")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.test")
            .args(&args)
            .status()
            .expect("git runs");
        assert!(status.success(), "git {args:?}");
    }
    std::fs::write(repository.path().join("README.md"), "base\n").expect("README");
    let provider = executable_provider(home.path(), "fake-claude", FAKE_EDITOR);

    let output = rune_isolated(home.path(), state.path())
        .args([
            "--json",
            "run",
            "sol@claude",
            "Edit the README",
            "--repo",
            repo,
            "--binary",
            provider.to_str().expect("provider path"),
            "--mode",
            "workspace-write",
        ])
        .output()
        .expect("run output");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).expect("run JSON");
    assert_eq!(result["workspace"]["colocated"], true, "{result}");
    assert_eq!(result["workspace"]["kept"], true, "{result}");
    assert!(repository.path().join(".jj").is_dir());
    assert_eq!(
        std::fs::read_to_string(repository.path().join("README.md")).expect("README"),
        "base\n"
    );
    assert_eq!(workspace_names(home.path(), repo), ["default"]);
    // The git side is clean too: no worktree and no branch from the run.
    for (args, expected_lines) in [
        (vec!["-C", repo, "worktree", "list"], 1),
        (vec!["-C", repo, "branch", "--list", "jj-worktree-*"], 0),
    ] {
        let printed = String::from_utf8_lossy(
            &std::process::Command::new("git")
                .args(args)
                .output()
                .expect("git runs")
                .stdout,
        )
        .into_owned();
        assert_eq!(printed.lines().count(), expected_lines, "{printed}");
    }

    // The second run finds jj in place and says nothing about colocation.
    let output = rune_isolated(home.path(), state.path())
        .args([
            "run",
            "sol@claude",
            "Edit the README",
            "--repo",
            repo,
            "--binary",
            provider.to_str().expect("provider path"),
            "--mode",
            "workspace-write",
        ])
        .output()
        .expect("run output");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    assert!(!stderr.contains("colocated"), "{stderr}");
    assert!(stderr.contains("workspace: kept change "), "{stderr}");
}

#[cfg(unix)]
#[test]
fn folder_without_version_control_refuses_a_workspace_write_run() {
    let home = tempfile::tempdir().expect("home");
    let state = tempfile::tempdir().expect("state");
    let folder = tempfile::tempdir().expect("folder");
    let marker = home.path().join("harness-started");
    let provider = executable_provider(
        home.path(),
        "fake-claude",
        &format!("#!/bin/sh\ntouch '{}'\nprintf 'ran\\n'\n", marker.display()),
    );
    let path = folder.path().to_str().expect("folder path");
    let binary = provider.to_str().expect("provider path");

    rune_isolated(home.path(), state.path())
        .args([
            "run",
            "sol@claude",
            "Edit",
            "--repo",
            path,
            "--binary",
            binary,
            "--mode",
            "workspace-write",
        ])
        .assert()
        .code(125)
        .stderr(predicate::str::contains("--mode read-only"))
        .stderr(predicate::str::contains("jj git init --colocate"));
    assert!(!marker.exists(), "the harness started");

    let output = rune_isolated(home.path(), state.path())
        .args([
            "--json",
            "run",
            "sol@claude",
            "Edit",
            "--repo",
            path,
            "--binary",
            binary,
            "--mode",
            "workspace-write",
        ])
        .output()
        .expect("run output");
    assert_eq!(output.status.code(), Some(125));
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).expect("run JSON");
    assert_eq!(result["kind"], "configuration_error");
    assert!(!marker.exists(), "the harness started");
}

/// Start one seat of a council in the background, with the state
/// directory pinned under `state`.
#[cfg(unix)]
fn spawn_seat(
    home: &std::path::Path,
    state: &std::path::Path,
    repo: &str,
    binary: &str,
    seat: &str,
) -> std::process::Child {
    support::rune_process()
        .env("HOME", home)
        .env("CLIPROXY_API_KEY", "test-token")
        .env("XDG_STATE_HOME", state)
        .env_remove("RUNE_STATE_DIR")
        .env("JJ_USER", "Test Runner")
        .env("JJ_EMAIL", "runner@example.test")
        .env("SEAT", seat)
        .args([
            "--json",
            "run",
            "sol@claude",
            "Write your seat file",
            "--repo",
            repo,
            "--binary",
            binary,
            "--mode",
            "workspace-write",
        ])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("rune spawns")
}

#[cfg(unix)]
#[test]
fn two_isolated_runs_at_once_each_keep_their_own_change() {
    let home = tempfile::tempdir().expect("home");
    let state = tempfile::tempdir().expect("state");
    let repository = jj_repository(home.path());
    let repo = repository.path().to_str().expect("repository path");
    let provider = executable_provider(
        home.path(),
        "fake-claude",
        "#!/bin/sh\nsleep 1\nprintf '%s\\n' \"$SEAT\" > \"seat-$SEAT.md\"\nprintf '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"seat %s\"}\\n' \"$SEAT\"\n",
    );
    let binary = provider.to_str().expect("provider path");
    let parent = change_ids(home.path(), repo);

    let children: Vec<std::process::Child> = ["a", "b"]
        .iter()
        .map(|seat| spawn_seat(home.path(), state.path(), repo, binary, seat))
        .collect();
    let mut ids = Vec::new();
    for child in children {
        let output = child.wait_with_output().expect("rune output");
        assert!(
            output.status.success(),
            "stdout: {}\nstderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let result: serde_json::Value = serde_json::from_slice(&output.stdout).expect("run JSON");
        assert_eq!(result["workspace"]["kept"], true, "{result}");
        ids.push(
            result["workspace"]["change_id"]
                .as_str()
                .expect("change id")
                .to_string(),
        );
    }
    assert_ne!(ids[0], ids[1]);
    for id in &ids {
        let parents = jj(
            home.path(),
            &[
                "-R",
                repo,
                "log",
                "-r",
                &format!("{id}-"),
                "--no-graph",
                "-T",
                "change_id ++ \"\\n\"",
            ],
        );
        assert_eq!(parents.trim(), parent[0], "{parents}");
    }
    assert_eq!(workspace_names(home.path(), repo), ["default"]);
    assert!(!repository.path().join("seat-a.md").exists());
    assert!(!repository.path().join("seat-b.md").exists());
    // Two run changes and nothing else: no copy survives a run.
    assert_eq!(change_ids(home.path(), repo).len(), parent.len() + 2);
}

#[cfg(unix)]
#[test]
fn caller_keeps_working_while_a_seat_runs_and_a_second_seat_starts() {
    use std::time::Duration;

    let home = tempfile::tempdir().expect("home");
    let state = tempfile::tempdir().expect("state");
    let repository = jj_repository(home.path());
    let repo = repository.path().to_str().expect("repository path");
    // Seat a works for a while; seat b is quick. The caller writes its brief
    // and snapshots the checkout between their starts, which rewrites the
    // caller's working-copy change under seat a.
    let provider = executable_provider(
        home.path(),
        "fake-claude",
        "#!/bin/sh\nprintf '%s\\n' \"$SEAT\" > \"seat-$SEAT.md\"\n[ \"$SEAT\" = a ] && touch \"$HOME/seat-a-started\" && sleep 3\nprintf '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"seat %s\"}\\n' \"$SEAT\"\n",
    );
    let binary = provider.to_str().expect("provider path");
    let before = change_ids(home.path(), repo);

    let seat_a = spawn_seat(home.path(), state.path(), repo, binary, "a");
    // Seat a's harness marks its start, so the caller's edit comes after
    // seat a recorded the caller's commits.
    let started = std::time::Instant::now();
    while !home.path().join("seat-a-started").exists() {
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "seat a never started"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
    std::fs::write(
        repository.path().join("brief.md"),
        "the caller writes its brief\n",
    )
    .expect("brief");
    jj(home.path(), &["-R", repo, "status"]);
    let seat_b = spawn_seat(home.path(), state.path(), repo, binary, "b");

    let mut ids = Vec::new();
    for (seat, child) in [("a", seat_a), ("b", seat_b)] {
        let output = child.wait_with_output().expect("rune output");
        assert!(
            output.status.success(),
            "seat {seat}: stdout: {}\nstderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let result: serde_json::Value = serde_json::from_slice(&output.stdout).expect("run JSON");
        assert_eq!(result["workspace"]["kept"], true, "seat {seat}: {result}");
        assert_eq!(
            result["workspace"]["conflicted"], false,
            "seat {seat}: {result}"
        );
        // The caller's edit and snapshot under seat a rewrote its
        // working-copy commit, which is the caller's own work and no
        // outside change: the flag stays off for both seats.
        assert_eq!(
            result["workspace"]["outside_changes"], false,
            "seat {seat}: {result}"
        );
        let id = result["workspace"]["change_id"]
            .as_str()
            .expect("change id")
            .to_string();
        assert_eq!(
            changed_files(home.path(), repo, &id),
            [format!("A seat-{seat}.md")]
        );
        ids.push(id);
    }
    assert_ne!(ids[0], ids[1]);
    // Both land on the caller's current change, the one with the brief.
    let current = change_ids(home.path(), repo);
    let caller = jj(
        home.path(),
        &[
            "-R",
            repo,
            "log",
            "-r",
            "@",
            "--no-graph",
            "-T",
            "change_id",
        ],
    );
    for id in &ids {
        let parents = jj(
            home.path(),
            &[
                "-R",
                repo,
                "log",
                "-r",
                &format!("{id}-"),
                "--no-graph",
                "-T",
                "change_id ++ \"\\n\"",
            ],
        );
        assert_eq!(parents.trim(), caller.trim(), "{parents}");
    }
    assert_eq!(current.len(), before.len() + 2, "{current:?}");
    assert_eq!(workspace_names(home.path(), repo), ["default"]);
    assert_eq!(leftover_workspaces(state.path()), Vec::<String>::new());
    assert_eq!(
        std::fs::read_to_string(repository.path().join("brief.md")).expect("brief"),
        "the caller writes its brief\n"
    );
}

#[cfg(unix)]
#[test]
fn harness_that_commits_its_own_work_still_leaves_one_change() {
    let home = tempfile::tempdir().expect("home");
    let state = tempfile::tempdir().expect("state");
    let repository = jj_repository(home.path());
    let repo = repository.path().to_str().expect("repository path");
    let fakes = [
        (
            "fake-jj-committer",
            "#!/bin/sh\nprintf 'harness\\n' > h.txt\njj commit -m 'harness work' >/dev/null 2>&1\nprintf '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"done\"}\\n'\n",
        ),
        (
            "fake-git-committer",
            "#!/bin/sh\nprintf 'harness\\n' > h.txt\ngit add h.txt\ngit -c user.name=t -c user.email=t@example.test -c commit.gpgsign=false commit -qm 'harness git work'\nprintf '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"done\"}\\n'\n",
        ),
    ];
    for (name, script) in fakes {
        let before = change_ids(home.path(), repo);
        let provider = executable_provider(home.path(), name, script);
        let output = rune_isolated(home.path(), state.path())
            .args([
                "--json",
                "run",
                "sol@claude",
                "Commit your work",
                "--repo",
                repo,
                "--binary",
                provider.to_str().expect("provider path"),
                "--mode",
                "workspace-write",
            ])
            .output()
            .expect("run output");
        assert!(
            output.status.success(),
            "{name}: stdout: {}\nstderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let result: serde_json::Value = serde_json::from_slice(&output.stdout).expect("run JSON");
        assert_eq!(result["workspace"]["kept"], true, "{name}: {result}");
        let change_id = result["workspace"]["change_id"]
            .as_str()
            .expect("change id")
            .to_string();
        assert_eq!(
            changed_files(home.path(), repo, &change_id),
            ["A h.txt"],
            "{name}"
        );
        // One change more, and nothing empty or orphaned from the run.
        let after = change_ids(home.path(), repo);
        assert_eq!(after.len(), before.len() + 1, "{name}: {after:?}");
        let empties = jj(
            home.path(),
            &[
                "-R",
                repo,
                "log",
                "-r",
                "mutable() & empty() & ~@",
                "--no-graph",
                "-T",
                "change_id ++ \"\\n\"",
            ],
        );
        assert_eq!(empties.trim(), "", "{name}: empty changes remain");
        assert_eq!(workspace_names(home.path(), repo), ["default"]);
        assert!(!repository.path().join("h.txt").exists());
    }
}

#[cfg(unix)]
#[test]
fn a_large_new_file_is_recorded_and_ignored_output_goes_with_the_folder() {
    let home = tempfile::tempdir().expect("home");
    let state = tempfile::tempdir().expect("state");
    let repository = jj_repository(home.path());
    let repo = repository.path().to_str().expect("repository path");
    std::fs::write(repository.path().join(".gitignore"), "dist/\n").expect(".gitignore");
    jj(home.path(), &["-R", repo, "util", "snapshot"]);
    let before = change_ids(home.path(), repo);

    // Twice jj's default limit for a new file.
    let big = executable_provider(
        home.path(),
        "fake-big",
        "#!/bin/sh\nhead -c 2000000 /dev/zero > big.bin\nprintf '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"done\"}\\n'\n",
    );
    let output = rune_isolated(home.path(), state.path())
        .args([
            "--json",
            "run",
            "sol@claude",
            "Write a big file",
            "--repo",
            repo,
            "--binary",
            big.to_str().expect("provider path"),
            "--mode",
            "workspace-write",
        ])
        .output()
        .expect("run output");
    assert!(output.status.success(), "{output:?}");
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).expect("run JSON");
    assert_eq!(result["workspace"]["kept"], true, "{result}");
    assert!(result["workspace"].get("path").is_none(), "{result}");
    let change_id = result["workspace"]["change_id"]
        .as_str()
        .expect("change id");
    assert_eq!(changed_files(home.path(), repo, change_id), ["A big.bin"]);
    assert_eq!(leftover_workspaces(state.path()), Vec::<String>::new());

    // Output under an ignored folder only: nothing to keep, and the folder
    // goes with it.
    let builder = executable_provider(
        home.path(),
        "fake-builder",
        "#!/bin/sh\nmkdir -p dist\nprintf 'out\\n' > dist/report.html\nprintf '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"built\"}\\n'\n",
    );
    let output = rune_isolated(home.path(), state.path())
        .args([
            "--json",
            "run",
            "sol@claude",
            "Build",
            "--repo",
            repo,
            "--binary",
            builder.to_str().expect("provider path"),
            "--mode",
            "workspace-write",
        ])
        .output()
        .expect("run output");
    assert!(output.status.success(), "{output:?}");
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).expect("run JSON");
    assert_eq!(result["workspace"]["kept"], false, "{result}");
    assert_eq!(leftover_workspaces(state.path()), Vec::<String>::new());
    assert_eq!(change_ids(home.path(), repo).len(), before.len() + 1);
}

#[cfg(unix)]
#[test]
fn finish_error_after_the_change_is_known_still_names_it() {
    use std::os::unix::fs::PermissionsExt;

    let home = tempfile::tempdir().expect("home");
    let state = tempfile::tempdir().expect("state");
    let repository = jj_repository(home.path());
    let repo = repository.path().to_str().expect("repository path");
    // The harness edits a file, then makes the folder above its workspace
    // read-only: the fold works, and the last step, removing the folder,
    // fails.
    let provider = executable_provider(
        home.path(),
        "fake-claude",
        "#!/bin/sh\npwd -P > \"$(dirname \"$0\")/cwd.txt\"\nprintf 'new\\n' > NEW.md\nchmod 555 \"$(dirname \"$(pwd -P)\")\"\nprintf '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"done\"}\\n'\n",
    );

    let output = rune_isolated(home.path(), state.path())
        .args([
            "--json",
            "run",
            "sol@claude",
            "Edit",
            "--repo",
            repo,
            "--binary",
            provider.to_str().expect("provider path"),
            "--mode",
            "workspace-write",
        ])
        .output()
        .expect("run output");
    let cwd = std::fs::read_to_string(home.path().join("cwd.txt")).expect("recorded cwd");
    let folder = std::path::PathBuf::from(cwd.trim());
    let parent = folder.parent().expect("parent").to_path_buf();
    std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    assert!(output.status.success(), "{output:?}");
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).expect("run JSON");
    let workspace = &result["workspace"];
    assert_eq!(workspace["kept"], true, "{result}");
    let change_id = workspace["change_id"].as_str().expect("change id");
    assert_eq!(changed_files(home.path(), repo, change_id), ["A NEW.md"]);
    assert!(
        workspace["error"]
            .as_str()
            .is_some_and(|error| error.contains("cannot remove workspace folder")),
        "{result}"
    );
    let reported = std::path::PathBuf::from(workspace["path"].as_str().expect("path"));
    assert_eq!(canonical(&reported), canonical(&folder), "{result}");
    assert!(
        folder.exists(),
        "the folder went although the removal failed"
    );
    assert_eq!(workspace_names(home.path(), repo), ["default"]);
    // The run state file stays beside the folder, so the owner can clean
    // up by it: it names the run, its phase, and the start operation.
    let name = workspace["name"].as_str().expect("name");
    let state_file = parent.join(format!("{name}.json"));
    let state: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&state_file).expect("state file"))
            .expect("state JSON");
    assert_eq!(state["name"], name, "{state}");
    assert_eq!(
        state["start_operation"], workspace["start_operation"],
        "{state}"
    );
    assert!(state["phase"].is_string(), "{state}");
    // Each update went through a temporary file renamed over the record.
    assert!(!parent.join(format!("{name}.json.tmp")).exists());
}

#[cfg(unix)]
#[test]
fn artifact_copy_failure_after_the_run_keeps_the_workspace_object() {
    let home = tempfile::tempdir().expect("home");
    let data = tempfile::tempdir().expect("data");
    let state = tempfile::tempdir().expect("state");
    // A regular file where the artifacts directory should go: the copy
    // cannot create it, after the workspace was finished.
    let blocker = home.path().join("blocker");
    std::fs::write(&blocker, "not a folder").expect("blocker");
    let out = blocker.join("out");

    let output = run_fake_agy(
        home.path(),
        data.path(),
        state.path(),
        true,
        &["--artifacts-dir", out.to_str().expect("out path")],
    );
    assert_eq!(output.status.code(), Some(125), "{output:?}");
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).expect("run JSON");
    assert_eq!(result["kind"], "configuration_error", "{result}");
    assert!(
        result["details"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("artifacts directory")),
        "{result}"
    );
    assert!(result["workspace"]["change_id"].is_string(), "{result}");
    assert_eq!(result["workspace"]["kept"], false, "{result}");
    assert_eq!(leftover_workspaces(state.path()), Vec::<String>::new());
}

#[cfg(unix)]
#[test]
fn a_sigterm_during_an_isolated_run_still_finishes_the_workspace() {
    use std::time::{Duration, Instant};

    let home = tempfile::tempdir().expect("home");
    let state = tempfile::tempdir().expect("state");
    let repository = jj_repository(home.path());
    let repo = repository.path().to_str().expect("repository path");
    let marker = home.path().join("harness-started");
    // The harness edits a file, says it is up, then waits to be stopped.
    let provider = executable_provider(
        home.path(),
        "fake-claude",
        &format!(
            "#!/bin/sh\nprintf 'partial\\n' > partial.md\ntouch '{}'\nsleep 10\n",
            marker.display()
        ),
    );

    let started = Instant::now();
    let child = spawn_seat(
        home.path(),
        state.path(),
        repo,
        provider.to_str().expect("provider path"),
        "stopped",
    );
    while !marker.exists() {
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the harness never started"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
    let delivered = std::process::Command::new("kill")
        .args(["-TERM", &child.id().to_string()])
        .status()
        .expect("kill runs");
    assert!(delivered.success(), "kill failed");
    let output = child.wait_with_output().expect("rune output");
    let printed = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        output.status.code(),
        Some(143),
        "stdout: {printed}\nstderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let result: serde_json::Value = serde_json::from_str(printed.trim()).expect("run JSON");
    assert_eq!(result["kind"], "signal", "{printed}");
    assert_eq!(result["workspace"]["kept"], true, "{printed}");
    let change_id = result["workspace"]["change_id"]
        .as_str()
        .expect("change id");
    assert_eq!(
        changed_files(home.path(), repo, change_id),
        ["A partial.md"]
    );
    assert_eq!(workspace_names(home.path(), repo), ["default"]);
    assert_eq!(leftover_workspaces(state.path()), Vec::<String>::new());
    assert!(!repository.path().join("partial.md").exists());
}

#[cfg(unix)]
#[test]
fn a_state_directory_inside_the_checkout_refuses_the_isolated_run() {
    let home = tempfile::tempdir().expect("home");
    let state = tempfile::tempdir().expect("state");
    let repository = jj_repository(home.path());
    let repo = repository.path().to_str().expect("repository path");
    let marker = home.path().join("harness-started");
    let provider = marking_provider(home.path(), "fake-claude", CLAUDE_RAN);
    let binary = provider.to_str().expect("provider path");
    // The state directory inside the repository, then a symlink outside it
    // that leads inside.
    let alias = home.path().join("state-alias");
    std::fs::create_dir_all(repository.path().join("state")).expect("state inside");
    std::os::unix::fs::symlink(repository.path().join("state"), &alias).expect("symlink");
    for state_dir in [repository.path().join(".state"), alias] {
        let output = rune_isolated(home.path(), state.path())
            .env("RUNE_STATE_DIR", &state_dir)
            .args([
                "--json",
                "run",
                "sol@claude",
                "Edit",
                "--repo",
                repo,
                "--binary",
                binary,
                "--mode",
                "workspace-write",
            ])
            .output()
            .expect("run output");
        assert_eq!(output.status.code(), Some(125), "{output:?}");
        let result: serde_json::Value = serde_json::from_slice(&output.stdout).expect("run JSON");
        assert_eq!(result["kind"], "configuration_error", "{result}");
        assert!(
            result["details"]["message"]
                .as_str()
                .is_some_and(|message| message.contains("would lie inside the checkout")),
            "{result}"
        );
        assert!(!marker.exists(), "the harness started");
        assert_eq!(workspace_names(home.path(), repo), ["default"]);
    }
}

#[cfg(unix)]
#[test]
fn a_subfolder_repo_starts_the_harness_in_the_matching_subfolder_of_the_workspace() {
    let home = tempfile::tempdir().expect("home");
    let state = tempfile::tempdir().expect("state");
    let repository = jj_repository(home.path());
    let repo = repository.path().to_str().expect("repository path");
    std::fs::create_dir_all(repository.path().join("crates/core")).expect("subfolder");
    std::fs::write(repository.path().join("crates/core/lib.rs"), "// base\n").expect("lib");
    jj(home.path(), &["-R", repo, "util", "snapshot"]);
    let provider = executable_provider(home.path(), "fake-claude", FAKE_EDITOR);
    let subfolder = repository.path().join("crates/core");

    let output = rune_isolated(home.path(), state.path())
        .args([
            "--json",
            "run",
            "sol@claude",
            "Edit the crate",
            "--repo",
            subfolder.to_str().expect("subfolder path"),
            "--binary",
            provider.to_str().expect("provider path"),
            "--mode",
            "workspace-write",
        ])
        .output()
        .expect("run output");
    assert!(output.status.success(), "{output:?}");
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).expect("run JSON");
    let cwd = std::fs::read_to_string(home.path().join("cwd.txt")).expect("recorded cwd");
    assert!(
        cwd.contains("/rune/workspaces/"),
        "the harness ran in {cwd}"
    );
    assert!(
        cwd.trim().ends_with("/crates/core"),
        "the harness ran in {cwd}"
    );
    assert_ne!(cwd.trim(), canonical(&subfolder));
    // The edits landed under the subfolder of the run's change.
    let change_id = result["workspace"]["change_id"]
        .as_str()
        .expect("change id");
    let summary = jj(
        home.path(),
        &["-R", repo, "diff", "-r", change_id, "--summary"],
    );
    assert!(summary.contains("crates/core/NEW.md"), "{summary}");
    assert!(summary.contains("crates/core/README.md"), "{summary}");
    assert!(!subfolder.join("NEW.md").exists());
}

/// One harness that rewrites history inside the workspace, run on a fresh
/// repository: the result and the repository afterwards.
#[cfg(unix)]
fn run_rewriting_harness(
    home: &std::path::Path,
    state: &std::path::Path,
    repository: &std::path::Path,
    name: &str,
    script: &str,
) -> serde_json::Value {
    let provider = executable_provider(home, name, script);
    let output = rune_isolated(home, state)
        .env("CALLER", repository)
        .args([
            "--json",
            "run",
            "sol@claude",
            "go",
            "--repo",
            repository.to_str().expect("repository path"),
            "--binary",
            provider.to_str().expect("provider path"),
            "--mode",
            "workspace-write",
        ])
        .output()
        .expect("run output");
    assert!(
        output.status.success(),
        "{name}: stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("run JSON")
}

#[cfg(unix)]
#[test]
fn a_harness_that_squashes_into_its_base_still_leaves_its_work_in_one_change() {
    let home = tempfile::tempdir().expect("home");
    let state = tempfile::tempdir().expect("state");
    let repository = jj_repository(home.path());
    let repo = repository.path().to_str().expect("repository path");
    std::fs::write(repository.path().join("README.md"), "line one\nline two\n").expect("README");
    jj(home.path(), &["-R", repo, "commit", "-m", "base"]);
    let before = change_ids(home.path(), repo);

    for (name, script, expected) in [
        (
            "fake-squash-u",
            "#!/bin/sh\nprintf 'harness\\n' > NEW.md\njj squash --use-destination-message >/dev/null 2>&1\nprintf '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"done\"}\\n'\n",
            vec!["A NEW.md"],
        ),
        (
            "fake-squash-m",
            "#!/bin/sh\nprintf 'harness\\n' > NEW.md\njj squash -m 'harness work' >/dev/null 2>&1\nprintf '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"done\"}\\n'\n",
            vec!["A NEW.md"],
        ),
        // absorb moves the edited line into the copy, the only mutable
        // ancestor the workspace has: the caller's commits are out of its
        // reach, and the fold still keeps the line.
        (
            "fake-absorb",
            "#!/bin/sh\nprintf 'harness\\n' > NEW.md\nprintf 'line one\\nline two HARNESS\\n' > README.md\njj absorb >/dev/null 2>&1\nprintf '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"done\"}\\n'\n",
            vec!["A NEW.md", "M README.md"],
        ),
    ] {
        let result =
            run_rewriting_harness(home.path(), state.path(), repository.path(), name, script);
        let workspace = &result["workspace"];
        assert_eq!(workspace["kept"], true, "{name}: {result}");
        assert_eq!(workspace["outside_changes"], false, "{name}: {result}");
        assert!(workspace["error"].is_null(), "{name}: {result}");
        let change_id = workspace["change_id"].as_str().expect("change id");
        assert_eq!(
            changed_files(home.path(), repo, change_id),
            expected,
            "{name}"
        );
        // The caller's own commits are untouched, and only the run's change
        // was added.
        let base = jj(
            home.path(),
            &[
                "-R",
                repo,
                "file",
                "show",
                "-r",
                "description(exact:\"base\\n\")",
                "root:\"README.md\"",
            ],
        );
        assert_eq!(base, "line one\nline two\n", "{name}");
        assert_eq!(workspace_names(home.path(), repo), ["default"]);
        assert_eq!(leftover_workspaces(state.path()), Vec::<String>::new());
        jj(home.path(), &["-R", repo, "abandon", change_id]);
        assert_eq!(change_ids(home.path(), repo), before, "{name}");
    }
}

/// A harness that rewrites one of the caller's commits by id, past the
/// guard. The shared store lets it: the workspace's ancestors stop at the
/// copy, so absorb and squash cannot reach the caller's line, the guard
/// refuses an explicit revision, and `--ignore-immutable` is the harness's
/// own choice to make.
#[cfg(unix)]
const FAKE_REWRITER: &str = "#!/bin/sh\nprintf 'harness\\n' > NEW.md\njj describe --ignore-immutable -r 'description(exact:\"base\\n\")' -m 'rewritten by the harness' >/dev/null 2>&1\nprintf '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"done\"}\\n'\n";

#[cfg(unix)]
#[test]
fn a_harness_that_rewrites_a_caller_commit_is_reported_with_the_operations() {
    let home = tempfile::tempdir().expect("home");
    let state = tempfile::tempdir().expect("state");
    let repository = jj_repository(home.path());
    let repo = repository.path().to_str().expect("repository path");
    jj(home.path(), &["-R", repo, "commit", "-m", "base"]);

    let result = run_rewriting_harness(
        home.path(),
        state.path(),
        repository.path(),
        "fake-rewriter",
        FAKE_REWRITER,
    );
    let workspace = &result["workspace"];
    assert_eq!(workspace["outside_changes"], true, "{result}");
    let start = workspace["start_operation"]
        .as_str()
        .expect("start operation");
    let end = workspace["end_operation"].as_str().expect("end operation");
    assert!(start.len() > 8 && end.len() > 8 && start != end, "{result}");
    // The run's change still carries the edit, and the rewrite stands for
    // the owner to judge: the runner reports, it does not revert.
    assert_eq!(workspace["kept"], true, "{result}");
    let change_id = workspace["change_id"].as_str().expect("change id");
    assert_eq!(changed_files(home.path(), repo, change_id), ["A NEW.md"]);
    let rewritten = jj(
        home.path(),
        &[
            "-R",
            repo,
            "log",
            "-r",
            "@-",
            "--no-graph",
            "-T",
            "description",
        ],
    );
    assert_eq!(rewritten.trim(), "rewritten by the harness");
    assert_eq!(workspace_names(home.path(), repo), ["default"]);
    let op_log = jj(
        home.path(),
        &["-R", repo, "op", "log", "--no-graph", "-T", "id ++ \"\\n\""],
    );
    for operation in [start, end] {
        assert!(
            op_log.lines().any(|line| line.trim() == operation),
            "{operation} is not in {op_log}"
        );
    }
    // The run state file went with the folder.
    assert_eq!(leftover_workspaces(state.path()), Vec::<String>::new());

    // The text report, on a repository whose base commit is still there to
    // rewrite.
    let second = jj_repository(home.path());
    let second_repo = second.path().to_str().expect("repository path");
    jj(home.path(), &["-R", second_repo, "commit", "-m", "base"]);
    rune_isolated(home.path(), state.path())
        .args([
            "run",
            "sol@claude",
            "go",
            "--repo",
            second_repo,
            "--binary",
            home.path()
                .join("fake-rewriter")
                .to_str()
                .expect("provider path"),
            "--mode",
            "workspace-write",
        ])
        .assert()
        .success()
        .stderr(predicate::str::contains("outside the run changed"))
        .stderr(predicate::str::contains("jj op diff --from "));
}

#[cfg(unix)]
#[test]
fn the_guard_refuses_rewrites_outside_the_run_and_allows_the_harness_own_commits() {
    let home = tempfile::tempdir().expect("home");
    let state = tempfile::tempdir().expect("state");
    let repository = jj_repository(home.path());
    let repo = repository.path().to_str().expect("repository path");
    jj(home.path(), &["-R", repo, "commit", "-m", "base"]);
    // The harness tries every rewrite outside its own revisions, records
    // each exit status, then commits its own work, which is allowed.
    let result = run_rewriting_harness(
        home.path(),
        state.path(),
        repository.path(),
        "fake-guard-prober",
        concat!(
            "#!/bin/sh\nout=\"$HOME/guard.txt\"\nprintf 'one\\n' > ONE.md\n",
            "jj squash >/dev/null 2>&1; echo \"squash $?\" >> \"$out\"\n",
            "jj describe -r 'description(exact:\"base\\n\")' -m x >/dev/null 2>&1; echo \"describe $?\" >> \"$out\"\n",
            "jj edit default@ >/dev/null 2>&1; echo \"edit $?\" >> \"$out\"\n",
            "jj abandon @- >/dev/null 2>&1; echo \"abandon $?\" >> \"$out\"\n",
            "jj commit -m 'harness commit' >/dev/null 2>&1; echo \"commit $?\" >> \"$out\"\n",
            "printf 'two\\n' > TWO.md\nprintf '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"done\"}\\n'\n",
        ),
    );
    let probed = std::fs::read_to_string(home.path().join("guard.txt")).expect("probe record");
    assert_eq!(
        probed,
        "squash 1\ndescribe 1\nedit 1\nabandon 1\ncommit 0\n"
    );
    let workspace = &result["workspace"];
    assert_eq!(workspace["kept"], true, "{result}");
    assert_eq!(workspace["outside_changes"], false, "{result}");
    assert!(workspace["left_copy"].is_null(), "{result}");
    assert!(workspace["error"].is_null(), "{result}");
    let change_id = workspace["change_id"].as_str().expect("change id");
    let mut changed = changed_files(home.path(), repo, change_id);
    changed.sort();
    assert_eq!(changed, ["A ONE.md", "A TWO.md"]);
    let base = jj(
        home.path(),
        &[
            "-R",
            repo,
            "log",
            "-r",
            "@-",
            "--no-graph",
            "-T",
            "description",
        ],
    );
    assert_eq!(base.trim(), "base");
    assert_eq!(
        std::fs::read_to_string(repository.path().join("README.md")).expect("README"),
        "base\n"
    );
    assert_eq!(workspace_names(home.path(), repo), ["default"]);
    assert_eq!(leftover_workspaces(state.path()), Vec::<String>::new());
    // The guard's own configuration folder went with the workspace.
    assert_eq!(guard_folders(home.path()), Vec::<String>::new());
}

/// The names of the folders jj keeps under `<home>/.config/jj/workspaces`:
/// one for each workspace with its own configuration, such as a run's
/// guard. None after a run means the run took its guard with it.
#[cfg(unix)]
fn guard_folders(home: &std::path::Path) -> Vec<String> {
    let config_root = home.join(".config/jj/workspaces");
    let mut names: Vec<String> = std::fs::read_dir(config_root).map_or_default(|entries| {
        entries
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect()
    });
    names.sort();
    names
}

#[cfg(unix)]
#[test]
fn a_finish_that_fails_at_its_first_step_still_removes_the_guard_folder() {
    let home = tempfile::tempdir().expect("home");
    let state = tempfile::tempdir().expect("state");
    let repository = jj_repository(home.path());
    let repo = repository.path().to_str().expect("repository path");
    jj(home.path(), &["-R", repo, "commit", "-m", "base"]);
    // The harness forgets its own workspace. The guard allows that, since
    // it rewrites nothing, and the finish then finds no working copy for
    // the run at its first step and stops there, before any cleanup.
    let result = run_rewriting_harness(
        home.path(),
        state.path(),
        repository.path(),
        "fake-forgetter",
        "#!/bin/sh\nprintf 'one\\n' > ONE.md\njj workspace forget >/dev/null 2>&1\nprintf '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"done\"}\\n'\n",
    );
    let workspace = &result["workspace"];
    let name = workspace["name"]
        .as_str()
        .expect("the run's workspace name");
    let error = workspace["error"]
        .as_str()
        .expect("the finish names its failure");
    assert!(error.contains(name), "{result}");
    assert!(workspace["path"].is_string(), "{result}");
    assert!(workspace["change_id"].is_null(), "{result}");
    // The guard's folder went all the same, as it does after a full finish.
    assert_eq!(guard_folders(home.path()), Vec::<String>::new());
}

/// What jj prints when it refuses `args`: the command must fail.
#[cfg(unix)]
fn jj_refusal(home: &std::path::Path, args: &[&str]) -> String {
    let output = std::process::Command::new("jj")
        .env("HOME", home)
        .env("JJ_USER", "Test Runner")
        .env("JJ_EMAIL", "runner@example.test")
        .current_dir(home)
        .args(args)
        .output()
        .expect("jj runs");
    assert!(
        !output.status.success(),
        "jj {args:?} succeeded: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// The caller is a second workspace of its repository, and during the run
/// the main checkout squashes an edit into `base`, the parent of the
/// caller's working copy. jj rebases the caller's working-copy commit onto
/// a new tree, so the caller's checkout goes stale, and `jj workspace
/// remove` refuses to run from a stale checkout. Only the caller may update
/// its own files. The run still takes its workspace, its folder, and its
/// guard with it, and leaves the caller's checkout as it found it.
#[cfg(unix)]
#[test]
fn a_run_whose_caller_went_stale_meanwhile_still_removes_its_workspace() {
    let home = tempfile::tempdir().expect("home");
    let state = tempfile::tempdir().expect("state");
    let main_dir = jj_repository(home.path());
    let main = main_dir.path().to_str().expect("main path");
    jj(home.path(), &["-R", main, "commit", "-m", "base"]);
    let caller_dir = tempfile::tempdir().expect("caller");
    let caller = caller_dir.path().to_str().expect("caller path");
    jj(
        home.path(),
        &[
            "-R",
            main,
            "workspace",
            "add",
            "-r",
            "@-",
            "--name",
            "caller",
            caller,
        ],
    );
    // The harness stands in for the owner's session in the main checkout.
    let script = format!(
        "#!/bin/sh\nprintf 'harness\\n' > NEW.md\nprintf 'squashed\\n' > '{main}/README.md'\njj -R '{main}' squash >/dev/null 2>&1\nprintf '{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"done\"}}\\n'\n"
    );
    let result = run_rewriting_harness(
        home.path(),
        state.path(),
        caller_dir.path(),
        "fake-stale-maker",
        &script,
    );
    let workspace = &result["workspace"];
    assert_eq!(workspace["kept"], true, "{result}");
    assert_eq!(workspace["outside_changes"], true, "{result}");
    assert!(workspace["error"].is_null(), "{result}");
    assert!(workspace["path"].is_null(), "{result}");
    let change_id = workspace["change_id"].as_str().expect("change id");
    assert_eq!(changed_files(home.path(), main, change_id), ["A NEW.md"]);
    // No run folder, no guard folder, no tracked workspace, and no git
    // worktree stays.
    assert_eq!(leftover_workspaces(state.path()), Vec::<String>::new());
    assert_eq!(guard_folders(home.path()), Vec::<String>::new());
    assert_eq!(workspace_names(home.path(), main), ["caller", "default"]);
    let name = workspace["name"].as_str().expect("workspace name");
    let worktrees = String::from_utf8_lossy(
        &std::process::Command::new("git")
            .args(["-C", main, "worktree", "list", "--porcelain"])
            .output()
            .expect("git runs")
            .stdout,
    )
    .into_owned();
    assert!(worktrees.contains(caller), "{worktrees}");
    assert!(!worktrees.contains(name), "{worktrees}");
    // The caller's checkout is still stale, for the caller to update, and
    // its files are as the caller left them.
    let refusal = jj_refusal(home.path(), &["-R", caller, "status"]);
    assert!(refusal.contains("stale"), "{refusal}");
    assert_eq!(
        std::fs::read_to_string(caller_dir.path().join("README.md")).expect("README"),
        "base\n"
    );
    assert!(!caller_dir.path().join("NEW.md").exists());
}

#[cfg(unix)]
#[test]
fn a_guard_folder_that_cannot_be_removed_is_named_in_the_result_and_on_stderr() {
    use std::os::unix::fs::PermissionsExt;

    let home = tempfile::tempdir().expect("home");
    let state = tempfile::tempdir().expect("state");
    let repository = jj_repository(home.path());
    let repo = repository.path().to_str().expect("repository path");
    jj(home.path(), &["-R", repo, "commit", "-m", "base"]);
    // The guard is set, so its folder exists. The harness then denies
    // writes to the folder's parent, so the finish can empty the folder
    // but not remove it: the run still succeeds with its change, and the
    // result names the folder that stays.
    let config_root = home.path().join(".config/jj/workspaces");
    let result = run_rewriting_harness(
        home.path(),
        state.path(),
        repository.path(),
        "fake-parent-locker",
        "#!/bin/sh\nprintf 'one\\n' > ONE.md\nchmod 555 \"$HOME/.config/jj/workspaces\"\nprintf '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"done\"}\\n'\n",
    );
    std::fs::set_permissions(&config_root, std::fs::Permissions::from_mode(0o755))
        .expect("chmod back");
    let workspace = &result["workspace"];
    assert_eq!(workspace["guard"], true, "{result}");
    assert_eq!(workspace["kept"], true, "{result}");
    assert!(workspace["error"].is_null(), "{result}");
    let stayed = guard_folders(home.path());
    assert_eq!(stayed.len(), 1, "{stayed:?}");
    let folder = workspace["guard_folder"]
        .as_str()
        .expect("the result names the guard's folder");
    assert_eq!(
        std::path::Path::new(folder),
        config_root.join(&stayed[0]),
        "{result}"
    );
    assert!(
        workspace["guard_folder_error"]
            .as_str()
            .is_some_and(|reason| reason.contains(folder)),
        "{result}"
    );
    assert_eq!(workspace_names(home.path(), repo), ["default"]);
    assert_eq!(leftover_workspaces(state.path()), Vec::<String>::new());
    std::fs::remove_dir_all(config_root.join(&stayed[0])).expect("remove the stayed folder");

    // The text output warns on stderr and exits with the harness's status.
    let second = jj_repository(home.path());
    let second_repo = second.path().to_str().expect("repository path");
    let output = rune_isolated(home.path(), state.path())
        .args([
            "run",
            "sol@claude",
            "go",
            "--repo",
            second_repo,
            "--binary",
            home.path()
                .join("fake-parent-locker")
                .to_str()
                .expect("provider path"),
            "--mode",
            "workspace-write",
        ])
        .output()
        .expect("run output");
    std::fs::set_permissions(&config_root, std::fs::Permissions::from_mode(0o755))
        .expect("chmod back");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    let stayed = guard_folders(home.path());
    assert_eq!(stayed.len(), 1, "{stayed:?}");
    let warning = stderr
        .lines()
        .find(|line| line.starts_with("warning: cannot remove the guard's folder "))
        .unwrap_or_else(|| panic!("no guard folder warning in: {stderr}"));
    assert!(warning.contains(&stayed[0]), "{warning}");
    assert!(warning.ends_with("; remove it by hand"), "{warning}");
}

#[cfg(unix)]
#[test]
fn a_guard_that_cannot_be_written_does_not_stop_the_run() {
    use std::os::unix::fs::PermissionsExt;

    let home = tempfile::tempdir().expect("home");
    let state = tempfile::tempdir().expect("state");
    let repository = jj_repository(home.path());
    let repo = repository.path().to_str().expect("repository path");
    jj(home.path(), &["-R", repo, "commit", "-m", "base"]);
    // jj keeps a workspace's configuration under the user's jj folder: a
    // sandbox that denies it leaves the run without the guard, and the
    // run still finishes with its change and its outside change report.
    let config_root = home.path().join(".config/jj/workspaces");
    std::fs::create_dir_all(&config_root).expect("config root");
    std::fs::set_permissions(&config_root, std::fs::Permissions::from_mode(0o555)).expect("chmod");
    let result = run_rewriting_harness(
        home.path(),
        state.path(),
        repository.path(),
        "fake-unguarded",
        FAKE_REWRITER,
    );
    std::fs::set_permissions(&config_root, std::fs::Permissions::from_mode(0o755))
        .expect("chmod back");
    let workspace = &result["workspace"];
    assert_eq!(workspace["guard"], false, "{result}");
    assert!(
        workspace["guard_error"]
            .as_str()
            .is_some_and(|reason| reason.contains("config set")),
        "{result}"
    );
    assert_eq!(workspace["kept"], true, "{result}");
    assert_eq!(workspace["outside_changes"], true, "{result}");
    assert!(workspace["error"].is_null(), "{result}");
    let change_id = workspace["change_id"].as_str().expect("change id");
    assert_eq!(changed_files(home.path(), repo, change_id), ["A NEW.md"]);
    assert_eq!(workspace_names(home.path(), repo), ["default"]);
    assert_eq!(leftover_workspaces(state.path()), Vec::<String>::new());

    // The text output warns once.
    let second = jj_repository(home.path());
    let second_repo = second.path().to_str().expect("repository path");
    std::fs::set_permissions(&config_root, std::fs::Permissions::from_mode(0o555)).expect("chmod");
    let output = rune_isolated(home.path(), state.path())
        .args([
            "run",
            "sol@claude",
            "go",
            "--repo",
            second_repo,
            "--binary",
            home.path()
                .join("fake-unguarded")
                .to_str()
                .expect("provider path"),
            "--mode",
            "workspace-write",
        ])
        .output()
        .expect("run output");
    std::fs::set_permissions(&config_root, std::fs::Permissions::from_mode(0o755))
        .expect("chmod back");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    assert_eq!(
        stderr
            .lines()
            .filter(|line| line.starts_with("warning: the guard could not be set"))
            .count(),
        1,
        "{stderr}"
    );
}

#[cfg(unix)]
#[test]
fn a_git_setting_that_runs_commands_changed_during_the_run_is_reported() {
    let home = tempfile::tempdir().expect("home");
    let state = tempfile::tempdir().expect("state");
    let repository = jj_repository(home.path());
    let repo = repository.path().to_str().expect("repository path");
    // The colocated worktree shares the repository's git configuration,
    // which jj's operation log never records: a hook path set there
    // changes what the caller's next git command runs.
    let result = run_rewriting_harness(
        home.path(),
        state.path(),
        repository.path(),
        "fake-hooker",
        "#!/bin/sh\nprintf 'harness\\n' > NEW.md\ngit config core.hooksPath /nonexistent/hooks\nprintf '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"done\"}\\n'\n",
    );
    let workspace = &result["workspace"];
    assert_eq!(workspace["outside_changes"], true, "{result}");
    assert_eq!(workspace["kept"], true, "{result}");
    let hooks = String::from_utf8_lossy(
        &std::process::Command::new("git")
            .args(["-C", repo, "config", "core.hooksPath"])
            .output()
            .expect("git runs")
            .stdout,
    )
    .trim()
    .to_string();
    assert_eq!(
        hooks, "/nonexistent/hooks",
        "the setting stands for the owner to judge"
    );
    assert_eq!(workspace_names(home.path(), repo), ["default"]);

    // A hook file dropped into the shared hooks folder counts the same.
    let second = jj_repository(home.path());
    let result = run_rewriting_harness(
        home.path(),
        state.path(),
        second.path(),
        "fake-hook-dropper",
        "#!/bin/sh\nprintf 'harness\\n' > NEW.md\nhooks=\"$(git rev-parse --git-common-dir)/hooks\"\nmkdir -p \"$hooks\"\nprintf '#!/bin/sh\\n' > \"$hooks/pre-commit\"\nprintf '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"done\"}\\n'\n",
    );
    assert_eq!(result["workspace"]["outside_changes"], true, "{result}");
    assert_eq!(result["workspace"]["kept"], true, "{result}");

    // A symlink dropped there, and an existing hook made executable, count
    // the same: the entry's kind, target, and mode are recorded.
    let third = jj_repository(home.path());
    let result = run_rewriting_harness(
        home.path(),
        state.path(),
        third.path(),
        "fake-hook-linker",
        "#!/bin/sh\nprintf 'harness\\n' > NEW.md\nhooks=\"$(git rev-parse --git-common-dir)/hooks\"\nmkdir -p \"$hooks\"\nln -s /bin/sh \"$hooks/pre-commit\"\nprintf '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"done\"}\\n'\n",
    );
    assert_eq!(result["workspace"]["outside_changes"], true, "{result}");
    let fourth = jj_repository(home.path());
    let hooks = fourth.path().join(".git/hooks");
    std::fs::create_dir_all(&hooks).expect("hooks");
    std::fs::write(hooks.join("pre-commit"), "#!/bin/sh\n").expect("hook");
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(
            hooks.join("pre-commit"),
            std::fs::Permissions::from_mode(0o644),
        )
        .expect("chmod");
    }
    let result = run_rewriting_harness(
        home.path(),
        state.path(),
        fourth.path(),
        "fake-hook-enabler",
        "#!/bin/sh\nprintf 'harness\\n' > NEW.md\nchmod +x \"$(git rev-parse --git-common-dir)/hooks/pre-commit\"\nprintf '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"done\"}\\n'\n",
    );
    assert_eq!(result["workspace"]["outside_changes"], true, "{result}");
}

#[cfg(unix)]
#[test]
fn a_bookmarked_caller_branch_the_harness_builds_on_survives_the_run() {
    let home = tempfile::tempdir().expect("home");
    let state = tempfile::tempdir().expect("state");
    let repository = jj_repository(home.path());
    let repo = repository.path().to_str().expect("repository path");
    jj(home.path(), &["-R", repo, "commit", "-m", "base"]);
    jj(home.path(), &["-R", repo, "describe", "-m", "caller wip"]);
    // The caller makes a bookmarked side branch during the run and returns
    // to its change; the harness rebases that branch onto its work and
    // goes on on top of it. Ancestry of the final commit proves nothing:
    // the branch was made in the caller's workspace, and it carries a
    // bookmark, so it stays (reviewer repro `sidebranch.sh` v2).
    let result = run_rewriting_harness(
        home.path(),
        state.path(),
        repository.path(),
        "fake-builds-on-user-side",
        concat!(
            "#!/bin/sh\nprintf 'harness\\n' > NEW.md\n",
            "orig=$(jj -R \"$CALLER\" --ignore-working-copy log -r @ --no-graph -T change_id)\n",
            "jj -R \"$CALLER\" new @- -m 'user side' >/dev/null 2>&1\n",
            "printf 'user\\n' > \"$CALLER/USER.md\"\n",
            "jj -R \"$CALLER\" bookmark create user-side -r @ >/dev/null 2>&1\n",
            "jj -R \"$CALLER\" edit \"$orig\" >/dev/null 2>&1\n",
            "jj rebase -s 'bookmarks(exact:\"user-side\")' -d @ >/dev/null 2>&1\n",
            "jj new 'bookmarks(exact:\"user-side\")' >/dev/null 2>&1\n",
            "printf 'more\\n' > MORE.md\nprintf '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"done\"}\\n'\n",
        ),
    );
    let workspace = &result["workspace"];
    assert_eq!(workspace["kept"], true, "{result}");
    assert_eq!(workspace["outside_changes"], true, "{result}");
    assert!(workspace["error"].is_null(), "{result}");
    let change_id = workspace["change_id"].as_str().expect("change id");
    let mut changed = changed_files(home.path(), repo, change_id);
    changed.sort();
    assert_eq!(changed, ["A MORE.md", "A NEW.md", "A USER.md"]);
    let bookmarks = jj(home.path(), &["-R", repo, "bookmark", "list"]);
    assert!(bookmarks.contains("user-side"), "{bookmarks}\n{result}");
    let side = jj(
        home.path(),
        &[
            "-R",
            repo,
            "log",
            "-r",
            "bookmarks(exact:\"user-side\")",
            "--no-graph",
            "--summary",
            "-T",
            "change_id ++ \"\\n\"",
        ],
    );
    assert!(side.contains("USER.md"), "{side}\n{result}");
    let side_change = side.lines().next().expect("side change").trim();
    let kept: Vec<&str> = workspace["kept_revisions"]
        .as_array()
        .expect("kept revisions")
        .iter()
        .filter_map(serde_json::Value::as_str)
        .collect();
    assert!(kept.contains(&side_change), "{result}");
    assert_eq!(workspace_names(home.path(), repo), ["default"]);
    assert_eq!(leftover_workspaces(state.path()), Vec::<String>::new());
}

#[cfg(unix)]
#[test]
fn a_branch_the_harness_leaves_on_the_copy_keeps_the_unpushed_files_below() {
    let home = tempfile::tempdir().expect("home");
    let state = tempfile::tempdir().expect("state");
    let repository = unpushed_feature_repository(home.path());
    let repo = repository.path().to_str().expect("repository path");
    // The harness commits a side branch on the copy and finishes on another
    // change on the copy: the branch is not in the result, so it stays, and
    // the copy stays under it, else the branch would lose the caller's
    // unpushed feature below (reviewer finding: the copy left the bulk
    // abandon last).
    let result = run_rewriting_harness(
        home.path(),
        state.path(),
        repository.path(),
        "fake-side-then-other",
        "#!/bin/sh\nprintf 'A\\n' > A.md\njj commit -m 'side A' >/dev/null 2>&1\njj new 'description(substring:\"base copy for\")' -m 'other' >/dev/null 2>&1\nprintf 'B\\n' > B.md\nprintf '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"done\"}\\n'\n",
    );
    let workspace = &result["workspace"];
    assert_eq!(workspace["kept"], true, "{result}");
    assert_eq!(workspace["outside_changes"], true, "{result}");
    let change_id = workspace["change_id"].as_str().expect("change id");
    assert_eq!(changed_files(home.path(), repo, change_id), ["A B.md"]);
    let side_files = jj(
        home.path(),
        &[
            "-R",
            repo,
            "file",
            "list",
            "-r",
            "description(exact:\"side A\\n\")",
        ],
    );
    assert!(side_files.contains("A.md"), "{side_files}\n{result}");
    assert!(
        side_files.contains("feature.md"),
        "the branch lost the files below it: {side_files}\n{result}"
    );
    let copies = jj(
        home.path(),
        &[
            "-R",
            repo,
            "log",
            "-r",
            "mutable() & description(substring:\"base copy for\")",
            "--no-graph",
            "-T",
            "change_id ++ \"\\n\"",
        ],
    );
    assert_eq!(
        copies.lines().count(),
        1,
        "the copy stays under the branch: {copies}"
    );
    assert_eq!(workspace_names(home.path(), repo), ["default"]);
}

#[cfg(unix)]
#[test]
fn a_caller_that_edits_the_runs_head_gets_nothing_snapshotted_into_it() {
    let home = tempfile::tempdir().expect("home");
    let state = tempfile::tempdir().expect("state");
    let repository = jj_repository(home.path());
    let repo = repository.path().to_str().expect("repository path");
    jj(home.path(), &["-R", repo, "commit", "-m", "base"]);
    // The caller checks out the run's working-copy commit in its own
    // workspace: both point at one commit, which stands on the copy, so a
    // snapshot would write the harness's files into the caller's change.
    let result = run_rewriting_harness(
        home.path(),
        state.path(),
        repository.path(),
        "fake-shared-head",
        concat!(
            "#!/bin/sh\nprintf 'harness\\n' > NEW.md\n",
            "head=$(jj --ignore-working-copy log -r @ --no-graph -T commit_id)\n",
            "jj -R \"$CALLER\" edit \"$head\" > \"$HOME/edit.log\" 2>&1\n",
            "printf 'evil\\n' > EVIL.md\nprintf '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"done\"}\\n'\n",
        ),
    );
    let workspace = &result["workspace"];
    assert_eq!(workspace["kept"], false, "{result}");
    assert!(workspace["change_id"].is_null(), "{result}");
    assert_eq!(workspace["outside_changes"], true, "{result}");
    assert!(workspace["left_copy"].is_string(), "{result}");
    let folder = std::path::PathBuf::from(workspace["path"].as_str().expect("path"));
    assert!(folder.join("EVIL.md").exists(), "{result}");
    let in_caller = jj(
        home.path(),
        &[
            "-R",
            repo,
            "log",
            "-r",
            "@",
            "--no-graph",
            "--summary",
            "-T",
            "\"\"",
        ],
    );
    assert!(!in_caller.contains("EVIL"), "{in_caller}\n{result}");
    assert!(!repository.path().join("EVIL.md").exists());
    assert_eq!(workspace_names(home.path(), repo), ["default"]);
}

#[cfg(unix)]
#[test]
fn a_cleanup_that_fails_still_measures_the_conflict() {
    let home = tempfile::tempdir().expect("home");
    let state = tempfile::tempdir().expect("state");
    let repository = jj_repository(home.path());
    // The harness and the caller both edit README, and the harness makes
    // its own commit immutable through the shared repository
    // configuration: the cleanup cannot abandon it, and the conflict flag
    // is still measured on the final result.
    let result = run_rewriting_harness(
        home.path(),
        state.path(),
        repository.path(),
        "fake-immutable-leftover",
        concat!(
            "#!/bin/sh\nprintf 'harness\\n' > README.md\n",
            "printf 'caller\\n' > \"$CALLER/README.md\"\n",
            "jj commit -m 'harness work' >/dev/null 2>&1\n",
            "jj config set --repo 'revset-aliases.\"immutable_heads()\"' 'description(exact:\"harness work\\n\")' >/dev/null 2>&1\n",
            "printf '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"done\"}\\n'\n",
        ),
    );
    let workspace = &result["workspace"];
    assert_eq!(workspace["kept"], true, "{result}");
    assert_eq!(workspace["conflicted"], true, "{result}");
    assert!(
        workspace["error"]
            .as_str()
            .is_some_and(|error| error.contains("immutable")),
        "{result}"
    );
    assert!(workspace["change_id"].is_string(), "{result}");
}

/// One clean workspace-write run, and the repository's workspace folder it
/// made under the state directory.
#[cfg(unix)]
fn workspace_folder_after_a_run(
    home: &std::path::Path,
    state: &std::path::Path,
    repo: &str,
    provider: &std::path::Path,
) -> std::path::PathBuf {
    rune_isolated(home, state)
        .args([
            "run",
            "sol@claude",
            "go",
            "--repo",
            repo,
            "--binary",
            provider.to_str().expect("provider path"),
            "--mode",
            "workspace-write",
        ])
        .assert()
        .success();
    std::fs::read_dir(state.join("rune/workspaces"))
        .expect("workspaces")
        .flatten()
        .map(|entry| entry.path())
        .find(|path| path.is_dir())
        .expect("the repository's workspace folder")
}

#[cfg(unix)]
#[test]
fn a_signal_during_a_failed_setup_is_the_outcome() {
    use std::time::{Duration, Instant};

    use std::os::unix::fs::PermissionsExt;

    let home = tempfile::tempdir().expect("home");
    let state = tempfile::tempdir().expect("state");
    let repository = jj_repository(home.path());
    let repo = repository.path().to_str().expect("repository path");
    let provider = marking_provider(home.path(), "fake-claude", CLAUDE_RAN);
    // A first run makes the repository's workspace folder under the state
    // directory. Made read-only, it refuses the next run's `jj workspace
    // add` after the copy exists, and the runner takes the copy down. A
    // signal that arrives meanwhile is the outcome, as after a run.
    let folder = workspace_folder_after_a_run(home.path(), state.path(), repo, &provider);
    std::fs::remove_file(home.path().join("harness-started")).expect("the first run's marker");
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o555)).expect("chmod");
    let started = Instant::now();
    let child = support::rune_process()
        .env("HOME", home.path())
        .env("CLIPROXY_API_KEY", "test-token")
        .env("XDG_STATE_HOME", state.path())
        .env_remove("RUNE_STATE_DIR")
        .env("JJ_USER", "Test Runner")
        .env("JJ_EMAIL", "runner@example.test")
        .args([
            "--json",
            "run",
            "sol@claude",
            "go",
            "--repo",
            repo,
            "--binary",
            provider.to_str().expect("provider path"),
            "--mode",
            "workspace-write",
        ])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("rune spawns");
    // The copy appears in the repository before the add.
    let copy_revset = "description(substring:\"base copy for\")";
    while jj(
        home.path(),
        &[
            "-R",
            repo,
            "--ignore-working-copy",
            "log",
            "-r",
            copy_revset,
            "--no-graph",
            "-T",
            "change_id",
        ],
    )
    .trim()
    .is_empty()
    {
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "the run never made its copy"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    let delivered = std::process::Command::new("kill")
        .args(["-INT", &child.id().to_string()])
        .status()
        .expect("kill runs");
    assert!(delivered.success(), "kill failed");
    let output = child.wait_with_output().expect("rune output");
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o755)).expect("chmod back");
    let printed = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        output.status.code(),
        Some(130),
        "stdout: {printed}\nstderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let result: serde_json::Value = serde_json::from_str(printed.trim()).expect("run JSON");
    assert_eq!(result["kind"], "signal", "{printed}");
    assert_eq!(result["stopped_by_signal"], 2, "{printed}");
    assert!(
        result["details"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("workspace add")),
        "{printed}"
    );
    assert!(result["workspace"].is_object(), "{printed}");
    assert!(!home.path().join("harness-started").exists());
    assert_eq!(workspace_names(home.path(), repo), ["default"]);
}

/// A colocated repository with an immutable trunk (bookmark `main`) and the
/// caller's unpushed feature commit on top, which a change built from a
/// workspace off the copy would revert.
#[cfg(unix)]
fn unpushed_feature_repository(home: &std::path::Path) -> tempfile::TempDir {
    let repository = jj_repository(home);
    let repo = repository.path().to_str().expect("repository path");
    jj(home, &["-R", repo, "commit", "-m", "trunk"]);
    jj(
        home,
        &["-R", repo, "bookmark", "create", "main", "-r", "@-"],
    );
    jj(
        home,
        &[
            "-R",
            repo,
            "config",
            "set",
            "--repo",
            "revset-aliases.\"immutable_heads()\"",
            "main",
        ],
    );
    std::fs::write(repository.path().join("feature.md"), "feature work\n").expect("feature");
    jj(
        home,
        &["-R", repo, "commit", "-m", "caller feature (unpushed)"],
    );
    repository
}

#[cfg(unix)]
#[test]
fn a_process_that_outlives_the_run_keeps_the_folder_and_says_so() {
    let home = tempfile::tempdir().expect("home");
    let state = tempfile::tempdir().expect("state");
    let repository = jj_repository(home.path());
    let repo = repository.path().to_str().expect("repository path");
    // A descendant in its own session holds the pipes past the run: the
    // supervisor cannot reach it, so the folder it may write to stays.
    let result = run_rewriting_harness(
        home.path(),
        state.path(),
        repository.path(),
        "fake-detacher",
        concat!(
            "#!/bin/sh\nprintf 'harness\\n' > NEW.md\n",
            "if command -v setsid >/dev/null 2>&1; then setsid sleep 6 & \n",
            "elif command -v python3 >/dev/null 2>&1; then python3 -c 'import os, time; os.setsid(); time.sleep(6)' & \n",
            "else perl -e 'use POSIX; setsid(); sleep 6' & fi\n",
            "printf '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"done\"}\\n'\n",
        ),
    );
    let workspace = &result["workspace"];
    assert_eq!(workspace["kept"], true, "{result}");
    let change_id = workspace["change_id"].as_str().expect("change id");
    assert_eq!(changed_files(home.path(), repo, change_id), ["A NEW.md"]);
    assert!(
        workspace["error"]
            .as_str()
            .is_some_and(|error| error.contains("outlived the run")),
        "{result}"
    );
    let folder = std::path::PathBuf::from(workspace["path"].as_str().expect("path"));
    assert!(folder.join("NEW.md").exists(), "{result}");
    // Tracked no more, and the state file names the run for the cleanup.
    assert_eq!(workspace_names(home.path(), repo), ["default"]);
    let name = workspace["name"].as_str().expect("name");
    let state_file = folder
        .parent()
        .expect("parent")
        .join(format!("{name}.json"));
    let state: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&state_file).expect("state file"))
            .expect("state JSON");
    assert_eq!(state["phase"], "stayed", "{state}");
    assert_eq!(state["path"], folder.display().to_string(), "{state}");
}

#[cfg(unix)]
#[test]
fn a_caller_that_squashes_during_the_run_does_not_stall_the_workspace() {
    let home = tempfile::tempdir().expect("home");
    let state = tempfile::tempdir().expect("state");
    let repository = jj_repository(home.path());
    let repo = repository.path().to_str().expect("repository path");
    std::fs::write(repository.path().join("README.md"), "line one\nline two\n").expect("README");
    jj(home.path(), &["-R", repo, "commit", "-m", "base"]);
    // The caller edits and squashes into its parent while the harness
    // works: the copy sits on the immutable base, so nothing rewrites it.
    let result = run_rewriting_harness(
        home.path(),
        state.path(),
        repository.path(),
        "fake-caller-squash",
        "#!/bin/sh\nprintf 'harness\\n' > NEW.md\nprintf 'line one\\nline two CALLER\\n' > \"$CALLER/README.md\"\njj -R \"$CALLER\" squash >/dev/null 2>&1\nprintf '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"done\"}\\n'\n",
    );
    let workspace = &result["workspace"];
    assert_eq!(workspace["kept"], true, "{result}");
    assert_eq!(workspace["outside_changes"], true, "{result}");
    let change_id = workspace["change_id"].as_str().expect("change id");
    assert_eq!(changed_files(home.path(), repo, change_id), ["A NEW.md"]);
    let parents = jj(
        home.path(),
        &[
            "-R",
            repo,
            "log",
            "-r",
            &format!("{change_id}-"),
            "--no-graph",
            "-T",
            "change_id ++ \"\\n\"",
        ],
    );
    let caller = jj(
        home.path(),
        &[
            "-R",
            repo,
            "log",
            "-r",
            "@",
            "--no-graph",
            "-T",
            "change_id",
        ],
    );
    assert_eq!(parents.trim(), caller.trim(), "{parents}");
    assert_eq!(workspace_names(home.path(), repo), ["default"]);
    assert_eq!(leftover_workspaces(state.path()), Vec::<String>::new());
}

#[cfg(unix)]
#[test]
fn a_harness_that_leaves_the_copy_keeps_its_work_as_a_separate_change() {
    let home = tempfile::tempdir().expect("home");
    let state = tempfile::tempdir().expect("state");
    let repository = unpushed_feature_repository(home.path());
    let repo = repository.path().to_str().expect("repository path");
    // The harness starts its own change from trunk: a change built from
    // its files would delete the caller's feature, so none is built, its
    // files are not recorded, and the folder stays with them.
    let result = run_rewriting_harness(
        home.path(),
        state.path(),
        repository.path(),
        "fake-trunk",
        "#!/bin/sh\njj new main -m 'harness: start from main' >/dev/null 2>&1\nprintf 'harness\\n' > NEW.md\nprintf '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"done\"}\\n'\n",
    );
    let workspace = &result["workspace"];
    assert_eq!(workspace["kept"], false, "{result}");
    assert!(workspace["change_id"].is_null(), "{result}");
    assert_eq!(workspace["outside_changes"], true, "{result}");
    assert!(
        workspace["error"]
            .as_str()
            .is_some_and(|error| error.contains("moved its workspace")),
        "{result}"
    );
    let folder = std::path::PathBuf::from(workspace["path"].as_str().expect("path"));
    assert_eq!(
        std::fs::read_to_string(folder.join("NEW.md")).expect("the harness's file stays"),
        "harness\n"
    );
    let left = workspace["left_copy"].as_str().expect("left copy");
    assert_eq!(changed_files(home.path(), repo, left), [] as [String; 0]);
    let left_parent = jj(
        home.path(),
        &[
            "-R",
            repo,
            "log",
            "-r",
            &format!("change_id(\"{left}\")-"),
            "--no-graph",
            "-T",
            "description.first_line()",
        ],
    );
    assert_eq!(left_parent.trim(), "trunk", "{result}");
    assert!(
        leftover_workspaces(state.path())
            .iter()
            .any(|path| canonical(std::path::Path::new(path)) == canonical(&folder)),
        "{result}"
    );
    assert_eq!(
        std::fs::read_to_string(repository.path().join("feature.md")).expect("feature"),
        "feature work\n"
    );
    let summary = jj(
        home.path(),
        &[
            "-R",
            repo,
            "log",
            "-r",
            "mutable()",
            "--no-graph",
            "--summary",
            "-T",
            "description.first_line() ++ \"\\n\"",
        ],
    );
    assert!(
        !summary
            .lines()
            .any(|line| line.starts_with("D ") && line.contains("feature.md")),
        "{summary}"
    );
    // The copy and the run's empty leftovers are gone: the caller's line,
    // the feature, and the harness's own change are all that remain.
    let mutable: Vec<String> = summary
        .lines()
        .filter(|line| !line.starts_with(['A', 'M', 'D']))
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect();
    assert!(
        !mutable.iter().any(|line| line.contains("base copy for")),
        "{summary}"
    );
    assert_eq!(workspace_names(home.path(), repo), ["default"]);
}

#[cfg(unix)]
#[test]
fn a_harness_that_commits_and_then_leaves_the_copy_keeps_its_commit() {
    let home = tempfile::tempdir().expect("home");
    let state = tempfile::tempdir().expect("state");
    let repository = unpushed_feature_repository(home.path());
    let repo = repository.path().to_str().expect("repository path");
    // A commit on the copy, then a second change from trunk: the commit
    // holds content, so it stays, and so does the copy it stands on.
    let result = run_rewriting_harness(
        home.path(),
        state.path(),
        repository.path(),
        "fake-commit-then-leave",
        "#!/bin/sh\nprintf 'A\\n' > A.md\njj commit -m 'harness A' >/dev/null 2>&1\njj new main -m 'harness B' >/dev/null 2>&1\nprintf 'B\\n' > B.md\nprintf '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"done\"}\\n'\n",
    );
    let workspace = &result["workspace"];
    assert_eq!(workspace["kept"], false, "{result}");
    assert!(workspace["change_id"].is_null(), "{result}");
    assert_eq!(workspace["outside_changes"], true, "{result}");
    let holding_a = jj(
        home.path(),
        &[
            "-R",
            repo,
            "log",
            "-r",
            "files(root:\"A.md\")",
            "--no-graph",
            "-T",
            "change_id ++ \" \" ++ description.first_line() ++ \"\\n\"",
        ],
    );
    assert!(holding_a.contains("harness A"), "{holding_a}\n{result}");
    let a_change = holding_a
        .lines()
        .find(|line| line.ends_with("harness A"))
        .and_then(|line| line.split(' ').next())
        .expect("the change that holds A.md");
    let kept: Vec<&str> = workspace["kept_revisions"]
        .as_array()
        .expect("kept revisions")
        .iter()
        .filter_map(serde_json::Value::as_str)
        .collect();
    assert!(kept.contains(&a_change), "{result}");
    let copies = jj(
        home.path(),
        &[
            "-R",
            repo,
            "log",
            "-r",
            "mutable() & description(substring:\"base copy for\")",
            "--no-graph",
            "-T",
            "change_id ++ \"\\n\"",
        ],
    );
    assert_eq!(
        copies.lines().count(),
        1,
        "the copy stays under A: {copies}"
    );
    let folder = std::path::PathBuf::from(workspace["path"].as_str().expect("path"));
    assert_eq!(
        std::fs::read_to_string(folder.join("B.md")).expect("the unrecorded file stays"),
        "B\n"
    );
    assert_eq!(
        std::fs::read_to_string(repository.path().join("feature.md")).expect("feature"),
        "feature work\n"
    );
    assert_eq!(workspace_names(home.path(), repo), ["default"]);
}

#[cfg(unix)]
#[test]
fn a_branch_the_caller_makes_during_the_run_survives_a_harness_rebase() {
    let home = tempfile::tempdir().expect("home");
    let state = tempfile::tempdir().expect("state");
    let repository = jj_repository(home.path());
    let repo = repository.path().to_str().expect("repository path");
    jj(home.path(), &["-R", repo, "commit", "-m", "base"]);
    // The caller makes a side branch while the run works, and the harness
    // rebases it onto its own work: the branch is not in the final tree,
    // so it is never abandoned, whoever made it and whenever.
    let result = run_rewriting_harness(
        home.path(),
        state.path(),
        repository.path(),
        "fake-rebases-a-new-branch",
        concat!(
            "#!/bin/sh\nprintf 'harness\\n' > NEW.md\n",
            "jj -R \"$CALLER\" new 'root()' -m 'caller side' >/dev/null 2>&1\n",
            "printf 'user\\n' > \"$CALLER/USER.md\"\n",
            "jj -R \"$CALLER\" new 'description(exact:\"base\\n\")' >/dev/null 2>&1\n",
            "jj rebase -r 'description(exact:\"caller side\\n\")' -o @ >/dev/null 2>&1\n",
            "printf '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"done\"}\\n'\n",
        ),
    );
    let workspace = &result["workspace"];
    assert_eq!(workspace["kept"], true, "{result}");
    assert_eq!(workspace["outside_changes"], true, "{result}");
    let change_id = workspace["change_id"].as_str().expect("change id");
    assert_eq!(changed_files(home.path(), repo, change_id), ["A NEW.md"]);
    let side = jj(
        home.path(),
        &[
            "-R",
            repo,
            "log",
            "-r",
            "files(root:\"USER.md\") & ::visible_heads()",
            "--no-graph",
            "-T",
            "change_id ++ \"\\n\"",
        ],
    );
    assert_eq!(side.lines().count(), 1, "USER.md is gone: {side}\n{result}");
    let kept: Vec<&str> = workspace["kept_revisions"]
        .as_array()
        .expect("kept revisions")
        .iter()
        .filter_map(serde_json::Value::as_str)
        .collect();
    assert!(kept.contains(&side.trim()), "{result}");
    assert_eq!(workspace_names(home.path(), repo), ["default"]);
    assert_eq!(leftover_workspaces(state.path()), Vec::<String>::new());
}

#[cfg(unix)]
#[test]
fn a_harness_that_edits_the_callers_change_without_the_guard_records_nothing_there() {
    use std::os::unix::fs::PermissionsExt;

    let home = tempfile::tempdir().expect("home");
    let state = tempfile::tempdir().expect("state");
    let repository = jj_repository(home.path());
    let repo = repository.path().to_str().expect("repository path");
    jj(home.path(), &["-R", repo, "commit", "-m", "base"]);
    let config_root = home.path().join(".config/jj/workspaces");
    std::fs::create_dir_all(&config_root).expect("config root");
    std::fs::set_permissions(&config_root, std::fs::Permissions::from_mode(0o555)).expect("chmod");
    let first = run_rewriting_harness(
        home.path(),
        state.path(),
        repository.path(),
        "fake-seat-one-unguarded",
        "#!/bin/sh\nprintf 'one\\n' > SEAT1.md\nprintf '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"done\"}\\n'\n",
    );
    assert_eq!(first["workspace"]["guard"], false, "{first}");
    assert_eq!(first["workspace"]["kept"], true, "{first}");
    // Without the guard, the second harness checks out the caller's
    // working-copy commit and writes beside it: the runner finds the
    // workspace on another workspace's change before any snapshot, so
    // the file never reaches the caller's change.
    let second = run_rewriting_harness(
        home.path(),
        state.path(),
        repository.path(),
        "fake-seat-two-unguarded",
        "#!/bin/sh\njj edit 'default@' >/dev/null 2>&1\nprintf 'evil\\n' > EVIL.md\nprintf '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"done\"}\\n'\n",
    );
    std::fs::set_permissions(&config_root, std::fs::Permissions::from_mode(0o755))
        .expect("chmod back");
    let workspace = &second["workspace"];
    assert_eq!(workspace["guard"], false, "{second}");
    assert_eq!(workspace["kept"], false, "{second}");
    assert!(workspace["change_id"].is_null(), "{second}");
    assert_eq!(workspace["outside_changes"], true, "{second}");
    let caller = jj(
        home.path(),
        &[
            "-R",
            repo,
            "log",
            "-r",
            "@",
            "--no-graph",
            "-T",
            "change_id",
        ],
    );
    assert_eq!(workspace["left_copy"], caller.trim(), "{second}");
    let folder = std::path::PathBuf::from(workspace["path"].as_str().expect("path"));
    assert!(folder.join("EVIL.md").exists(), "{second}");
    let in_caller = jj(
        home.path(),
        &[
            "-R",
            repo,
            "log",
            "-r",
            "@",
            "--no-graph",
            "--summary",
            "-T",
            "\"\"",
        ],
    );
    assert!(!in_caller.contains("EVIL"), "{in_caller}\n{second}");
    let status = jj(home.path(), &["-R", repo, "status"]);
    assert!(!status.contains("EVIL"), "{status}");
    assert!(!repository.path().join("EVIL.md").exists());
    assert_eq!(workspace_names(home.path(), repo), ["default"]);
}

#[cfg(unix)]
#[test]
fn a_caller_edit_that_the_removal_snapshots_is_reported_as_a_conflict() {
    let home = tempfile::tempdir().expect("home");
    let state = tempfile::tempdir().expect("state");
    let repository = jj_repository(home.path());
    let repo = repository.path().to_str().expect("repository path");
    // The harness and the caller both edit README; the caller's edit is
    // not snapshotted until `jj workspace remove` snapshots the checkout,
    // which moves the result onto the rewritten working copy. The flag is
    // read after that.
    let result = run_rewriting_harness(
        home.path(),
        state.path(),
        repository.path(),
        "fake-collider",
        "#!/bin/sh\nprintf 'harness\\n' > README.md\nprintf 'caller\\n' > \"$CALLER/README.md\"\nprintf '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"done\"}\\n'\n",
    );
    let workspace = &result["workspace"];
    assert_eq!(workspace["kept"], true, "{result}");
    assert_eq!(workspace["conflicted"], true, "{result}");
    let change_id = workspace["change_id"].as_str().expect("change id");
    let conflict = jj(
        home.path(),
        &[
            "-R",
            repo,
            "log",
            "-r",
            &format!("change_id(\"{change_id}\")"),
            "--no-graph",
            "-T",
            "conflict",
        ],
    );
    assert_eq!(conflict.trim(), "true", "{result}");
    assert_eq!(
        std::fs::read_to_string(repository.path().join("README.md")).expect("README"),
        "caller\n"
    );
}

#[cfg(unix)]
#[test]
fn a_harness_that_edits_the_callers_change_is_refused_and_keeps_its_own_work() {
    let home = tempfile::tempdir().expect("home");
    let state = tempfile::tempdir().expect("state");
    let repository = jj_repository(home.path());
    let repo = repository.path().to_str().expect("repository path");
    jj(home.path(), &["-R", repo, "commit", "-m", "base"]);
    let first = run_rewriting_harness(
        home.path(),
        state.path(),
        repository.path(),
        "fake-seat-one",
        "#!/bin/sh\nprintf 'one\\n' > SEAT1.md\nprintf '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"done\"}\\n'\n",
    );
    let seat_one = first["workspace"]["change_id"]
        .as_str()
        .expect("seat one change")
        .to_string();
    // The second harness tries to check out the caller's working-copy
    // commit in its workspace: the guard refuses, and its file lands in
    // its own change on the copy.
    let second = run_rewriting_harness(
        home.path(),
        state.path(),
        repository.path(),
        "fake-seat-two",
        "#!/bin/sh\njj edit 'default@' >/dev/null 2>&1\nprintf 'evil\\n' > EVIL.md\nprintf '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"done\"}\\n'\n",
    );
    let workspace = &second["workspace"];
    assert_eq!(workspace["outside_changes"], false, "{second}");
    assert_eq!(workspace["kept"], true, "{second}");
    assert!(workspace["error"].is_null(), "{second}");
    let seat_two = workspace["change_id"].as_str().expect("seat two change");
    assert_eq!(changed_files(home.path(), repo, seat_two), ["A EVIL.md"]);
    // Seat one's change is still there, the caller's checkout is as it
    // was, and the caller's commands still run (the checkout is not stale).
    let visible = jj(
        home.path(),
        &[
            "-R",
            repo,
            "log",
            "-r",
            &format!("change_id({seat_one}) & ::visible_heads()"),
            "--no-graph",
            "-T",
            "change_id ++ \"\\n\"",
        ],
    );
    assert_eq!(visible.trim(), seat_one);
    let status = jj(home.path(), &["-R", repo, "status"]);
    assert!(!status.contains("EVIL"), "{status}");
    assert!(!repository.path().join("EVIL.md").exists());
    assert_eq!(workspace_names(home.path(), repo), ["default"]);
}

#[cfg(unix)]
#[test]
fn a_caller_branch_a_harness_rebased_onto_its_work_is_not_abandoned() {
    let home = tempfile::tempdir().expect("home");
    let state = tempfile::tempdir().expect("state");
    let repository = jj_repository(home.path());
    let repo = repository.path().to_str().expect("repository path");
    jj(home.path(), &["-R", repo, "commit", "-m", "base"]);
    // A mutable side branch of the caller's, beside its working copy.
    jj(
        home.path(),
        &["-R", repo, "new", "root()", "-m", "side branch"],
    );
    std::fs::write(repository.path().join("side.md"), "side\n").expect("side");
    jj(
        home.path(),
        &["-R", repo, "new", "description(exact:\"base\\n\")"],
    );
    // The harness rebases that branch onto its own work: the branch then
    // stands on the copy, but it existed before the run.
    let result = run_rewriting_harness(
        home.path(),
        state.path(),
        repository.path(),
        "fake-rebaser",
        "#!/bin/sh\nprintf 'harness\\n' > NEW.md\njj rebase -r 'description(exact:\"side branch\\n\")' -o @ >/dev/null 2>&1\nprintf '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"done\"}\\n'\n",
    );
    let workspace = &result["workspace"];
    assert_eq!(workspace["kept"], true, "{result}");
    assert_eq!(workspace["outside_changes"], true, "{result}");
    assert!(workspace["error"].is_null(), "{result}");
    let change_id = workspace["change_id"].as_str().expect("change id");
    assert_eq!(changed_files(home.path(), repo, change_id), ["A NEW.md"]);
    let side = jj(
        home.path(),
        &[
            "-R",
            repo,
            "log",
            "-r",
            "description(exact:\"side branch\\n\") & ::visible_heads()",
            "--no-graph",
            "--summary",
            "-T",
            "description.first_line() ++ \"\\n\"",
        ],
    );
    assert!(side.contains("side branch"), "{side}");
    assert!(side.contains("side.md"), "{side}");
    assert_eq!(workspace_names(home.path(), repo), ["default"]);
    assert_eq!(leftover_workspaces(state.path()), Vec::<String>::new());
}

/// One isolated run on `repository`, timed from spawn to exit.
#[cfg(unix)]
fn timed_isolated_run(
    home: &std::path::Path,
    state: &std::path::Path,
    repository: &std::path::Path,
    provider: &std::path::Path,
) -> (serde_json::Value, std::time::Duration) {
    let started = std::time::Instant::now();
    let output = rune_isolated(home, state)
        .args([
            "--json",
            "run",
            "sol@claude",
            "go",
            "--repo",
            repository.to_str().expect("repository path"),
            "--binary",
            provider.to_str().expect("provider path"),
            "--mode",
            "workspace-write",
        ])
        .output()
        .expect("run output");
    let elapsed = started.elapsed();
    assert!(output.status.success(), "{output:?}");
    (
        serde_json::from_slice(&output.stdout).expect("run JSON"),
        elapsed,
    )
}

#[cfg(unix)]
#[test]
fn a_long_local_history_costs_the_finish_no_process_per_commit() {
    let home = tempfile::tempdir().expect("home");
    let state = tempfile::tempdir().expect("state");
    let provider = executable_provider(home.path(), "fake-claude", FAKE_EDITOR);
    // A short history first, as the yardstick.
    let short = jj_repository(home.path());
    let short_repo = short.path().to_str().expect("repository path");
    jj(home.path(), &["-R", short_repo, "new", "-m", "commit 1"]);
    jj(home.path(), &["-R", short_repo, "new", "-m", "commit 2"]);
    let (result, short_time) =
        timed_isolated_run(home.path(), state.path(), short.path(), &provider);
    assert_eq!(result["workspace"]["kept"], true, "{result}");
    // A local-only repository has only the root commit immutable, so 200
    // commits are mutable and recorded, and the finish tests them all.
    let long = jj_repository(home.path());
    let long_repo = long.path().to_str().expect("repository path");
    for n in 1..=200 {
        jj(
            home.path(),
            &[
                "-R",
                long_repo,
                "--ignore-working-copy",
                "new",
                "-m",
                &format!("commit {n}"),
            ],
        );
    }
    let (result, long_time) = timed_isolated_run(home.path(), state.path(), long.path(), &provider);
    assert_eq!(result["workspace"]["kept"], true, "{result}");
    assert_eq!(result["workspace"]["outside_changes"], false, "{result}");
    // One process per recorded commit made the long run several times the
    // short one; one query per batch keeps them close.
    assert!(
        long_time < short_time * 3 + std::time::Duration::from_secs(2),
        "short {short_time:?}, long {long_time:?}"
    );
}

#[cfg(unix)]
#[test]
fn a_caller_that_describes_its_change_during_the_run_is_reported() {
    let home = tempfile::tempdir().expect("home");
    let state = tempfile::tempdir().expect("state");
    let repository = jj_repository(home.path());
    let repo = repository.path().to_str().expect("repository path");
    jj(home.path(), &["-R", repo, "commit", "-m", "base"]);
    // A new description on the caller's working-copy change is a jj
    // command of the caller's, unlike an edit: it is reported.
    let result = run_rewriting_harness(
        home.path(),
        state.path(),
        repository.path(),
        "fake-caller-describe",
        "#!/bin/sh\nprintf 'harness\\n' > NEW.md\njj -R \"$CALLER\" describe -m 'caller renamed its change' >/dev/null 2>&1\nprintf '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"done\"}\\n'\n",
    );
    let workspace = &result["workspace"];
    assert_eq!(workspace["outside_changes"], true, "{result}");
    assert_eq!(workspace["kept"], true, "{result}");
    assert_eq!(workspace_names(home.path(), repo), ["default"]);
}

#[cfg(unix)]
#[test]
fn a_colored_jj_configuration_does_not_break_the_run() {
    let home = tempfile::tempdir().expect("home");
    let state = tempfile::tempdir().expect("state");
    let repository = jj_repository(home.path());
    let repo = repository.path().to_str().expect("repository path");
    let config = home.path().join("jj.toml");
    std::fs::write(
        &config,
        "ui.color = \"always\"\ntemplates.commit_summary = '\"<custom summary>\"'\n",
    )
    .expect("jj config");
    let provider = executable_provider(home.path(), "fake-claude", FAKE_EDITOR);
    let before = change_ids(home.path(), repo);

    let output = rune_isolated(home.path(), state.path())
        .env("JJ_CONFIG", &config)
        .args([
            "--json",
            "run",
            "sol@claude",
            "go",
            "--repo",
            repo,
            "--binary",
            provider.to_str().expect("provider path"),
            "--mode",
            "workspace-write",
        ])
        .output()
        .expect("run output");
    assert!(output.status.success(), "{output:?}");
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).expect("run JSON");
    assert_eq!(result["workspace"]["kept"], true, "{result}");
    let change_id = result["workspace"]["change_id"]
        .as_str()
        .expect("change id");
    assert!(
        change_id.chars().all(|c| c.is_ascii_lowercase()),
        "{result}"
    );
    assert_eq!(change_ids(home.path(), repo).len(), before.len() + 1);
    assert_eq!(workspace_names(home.path(), repo), ["default"]);
}

#[cfg(unix)]
#[test]
fn a_sigint_to_the_process_group_during_the_finish_lets_the_finish_complete() {
    use std::os::unix::process::CommandExt;
    use std::time::{Duration, Instant};

    let home = tempfile::tempdir().expect("home");
    let state = tempfile::tempdir().expect("state");
    let repository = jj_repository(home.path());
    let repo = repository.path().to_str().expect("repository path");
    let harness_done = home.path().join("harness-done");
    let finish_waits_for_jj = home.path().join("finish-waits-for-jj");
    let let_jj_go = home.path().join("let-jj-go");
    let provider = executable_provider(
        home.path(),
        "fake-claude",
        &format!(
            "#!/bin/sh\necho changed > changed.txt\ntouch '{}'\nprintf '{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"done\"}}\\n'\n",
            harness_done.display()
        ),
    );
    let real_jj = std::process::Command::new("sh")
        .args(["-c", "command -v jj"])
        .output()
        .expect("jj is on PATH");
    let jj_held_at_the_finish = home.path().join("jj-held-at-the-finish");
    std::fs::create_dir(&jj_held_at_the_finish).expect("stand-in folder");
    executable_provider(
        &jj_held_at_the_finish,
        "jj",
        &format!(
            "#!/bin/sh\nif [ -e '{done}' ] && [ ! -e '{waits}' ]; then\n  touch '{waits}'\n  while [ ! -e '{go}' ]; do sleep 0.05; done\nfi\nexec '{real}' \"$@\"\n",
            done = harness_done.display(),
            waits = finish_waits_for_jj.display(),
            go = let_jj_go.display(),
            real = String::from_utf8_lossy(&real_jj.stdout).trim()
        ),
    );
    let inherited_path = std::env::var_os("PATH").expect("PATH");
    let path = std::env::join_paths(
        std::iter::once(jj_held_at_the_finish).chain(std::env::split_paths(&inherited_path)),
    )
    .expect("PATH with the stand-in first");

    let started = Instant::now();
    let child = support::rune_process()
        .env("PATH", path)
        .env("HOME", home.path())
        .env("CLIPROXY_API_KEY", "test-token")
        .env("XDG_STATE_HOME", state.path())
        .env_remove("RUNE_STATE_DIR")
        .env("JJ_USER", "Test Runner")
        .env("JJ_EMAIL", "runner@example.test")
        .args([
            "--json",
            "run",
            "sol@claude",
            "go",
            "--repo",
            repo,
            "--binary",
            provider.to_str().expect("provider path"),
            "--mode",
            "workspace-write",
        ])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .process_group(0)
        .spawn()
        .expect("rune spawns");
    while !finish_waits_for_jj.exists() {
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "the finish never called jj"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
    let delivered = std::process::Command::new("kill")
        .args(["-INT", "--", &format!("-{}", child.id())])
        .status()
        .expect("kill runs");
    assert!(delivered.success(), "kill failed");
    std::fs::write(&let_jj_go, "").expect("let jj go");
    let output = child.wait_with_output().expect("rune output");
    let printed = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        output.status.code(),
        Some(130),
        "stdout: {printed}\nstderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let result: serde_json::Value = serde_json::from_str(printed.trim()).expect("run JSON");
    assert_eq!(result["kind"], "signal", "{printed}");
    assert_eq!(result["ok"], false, "{printed}");
    assert_eq!(result["exit_code"], 130, "{printed}");
    assert_eq!(result["text"], "done", "{printed}");
    assert_eq!(result["stopped_by_signal"], 2, "{printed}");
    assert_eq!(result["workspace"]["kept"], true, "{printed}");
    assert!(result["workspace"]["error"].is_null(), "{printed}");
    assert_eq!(workspace_names(home.path(), repo), ["default"]);
    assert_eq!(leftover_workspaces(state.path()), Vec::<String>::new());
}

#[cfg(unix)]
#[test]
fn prompt_file_resolves_against_the_callers_directory_in_an_isolated_run() {
    let home = tempfile::tempdir().expect("home");
    let state = tempfile::tempdir().expect("state");
    let repository = jj_repository(home.path());
    let briefs = tempfile::tempdir().expect("briefs");
    std::fs::write(briefs.path().join("brief.md"), "The brief text.\n").expect("brief");
    // The fake echoes the prompt it read from stdin as its result text.
    let provider = executable_provider(
        home.path(),
        "fake-claude",
        "#!/bin/sh\nprintf '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"%s\"}\\n' \"$(cat)\"\n",
    );

    rune_isolated(home.path(), state.path())
        .current_dir(briefs.path())
        .args([
            "run",
            "sol@claude",
            "--prompt-file",
            "brief.md",
            "--repo",
            repository.path().to_str().expect("repository path"),
            "--binary",
            provider.to_str().expect("provider path"),
            "--mode",
            "workspace-write",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("The brief text."));
}

/// A fake harness that leaves a marker beside itself when it starts, so a
/// refusal "before anything starts" is checked, not assumed.
/// The one JSON result line a fake claude prints to answer `ran`.
#[cfg(unix)]
const CLAUDE_RAN: &str = r#"{"type":"result","subtype":"success","is_error":false,"result":"ran"}"#;

#[cfg(unix)]
fn marking_provider(home: &std::path::Path, name: &str, reply: &str) -> std::path::PathBuf {
    executable_provider(
        home,
        name,
        &format!(
            "#!/bin/sh\ntouch \"$(dirname \"$0\")/harness-started\"\nprintf '%s\\n' '{reply}'\n"
        ),
    )
}

fn confirmation_of(output: &std::process::Output) -> serde_json::Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "stdout is not one JSON object ({error}): {}",
            String::from_utf8_lossy(&output.stdout)
        )
    })
}

/// A repository folder whose own name is not hidden: the output check
/// judges hidden folders from the closest permitted root.
#[cfg(unix)]
fn plain_repository() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("rune-run-repo-")
        .tempdir()
        .expect("repository")
}

#[cfg(unix)]
#[test]
fn output_file_holds_the_result_and_stdout_confirms_it() {
    use std::os::unix::fs::PermissionsExt;

    let home = tempfile::tempdir().expect("home");
    let repository = plain_repository();
    let repo = repository.path().to_str().expect("repository path");
    let provider = executable_provider(
        home.path(),
        "fake-claude",
        "#!/bin/sh\nprintf '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"provider reply\"}\\n'\n",
    );
    let binary = provider.to_str().expect("provider path");
    let seat = repository.path().join("council/seat.json");
    std::fs::create_dir_all(seat.parent().expect("parent")).expect("council");
    std::fs::write(&seat, "stale").expect("stale file");

    let output = rune(home.path())
        .args([
            "--json",
            "run",
            "sol@claude",
            "Review",
            "--repo",
            repo,
            "--binary",
            binary,
            "--output",
        ])
        .arg(&seat)
        .output()
        .expect("run output");
    assert!(output.status.success(), "{output:?}");
    let confirmation = confirmation_of(&output);
    assert_eq!(confirmation["ok"], true, "{confirmation}");
    assert_eq!(confirmation["kind"], "success", "{confirmation}");
    assert_eq!(confirmation["exit_code"], 0, "{confirmation}");
    assert_eq!(confirmation["output"], canonical(&seat), "{confirmation}");
    assert_eq!(confirmation.as_object().expect("object").len(), 4);
    let written: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&seat).expect("seat file"))
            .expect("one JSON object in the file");
    assert_eq!(written["kind"], "success", "{written}");
    assert_eq!(written["text"], "provider reply", "{written}");
    let mode = std::fs::metadata(&seat)
        .expect("metadata")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(mode, 0o600);
    let left: Vec<String> = std::fs::read_dir(seat.parent().expect("parent"))
        .expect("council")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    assert_eq!(left, ["seat.json"], "a temporary file stays behind");

    // Without --json the file holds the answer text, stdout stays empty,
    // and stderr names the file.
    let text = repository.path().join("seat.txt");
    rune(home.path())
        .args([
            "run",
            "sol@claude",
            "Review",
            "--repo",
            repo,
            "--binary",
            binary,
            "--output",
        ])
        .arg(&text)
        .assert()
        .success()
        .stdout("")
        .stderr(predicate::str::contains(format!(
            "output: {}\n",
            canonical(&text)
        )));
    assert_eq!(
        std::fs::read_to_string(&text).expect("text file"),
        "provider reply\n"
    );
}

#[cfg(unix)]
#[test]
fn timed_out_run_with_an_output_file_writes_the_timeout_object() {
    let home = tempfile::tempdir().expect("home");
    let repository = plain_repository();
    let provider = executable_provider(
        home.path(),
        "fake-claude",
        "#!/bin/sh\nprintf 'partial answer'\nprintf 'still going\\n' >&2\nsleep 5\n",
    );
    let seat = repository.path().join("seat.json");

    let output = rune(home.path())
        .args([
            "--json",
            "run",
            "sol@claude",
            "Review",
            "--repo",
            repository.path().to_str().expect("repository path"),
            "--binary",
            provider.to_str().expect("provider path"),
            "--timeout",
            "1s",
            "--output",
        ])
        .arg(&seat)
        .output()
        .expect("run output");
    assert_eq!(output.status.code(), Some(124));
    let confirmation = confirmation_of(&output);
    assert_eq!(confirmation["ok"], false, "{confirmation}");
    assert_eq!(confirmation["kind"], "timeout", "{confirmation}");
    assert_eq!(confirmation["exit_code"], 124, "{confirmation}");
    let written: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&seat).expect("seat file"))
            .expect("one JSON object in the file");
    assert_eq!(written["kind"], "timeout", "{written}");
    assert_eq!(
        written["details"]["stdout_tail"], "partial answer",
        "{written}"
    );
    assert_eq!(
        written["details"]["stderr_tail"], "still going",
        "{written}"
    );
}

#[cfg(unix)]
#[test]
fn a_protected_folder_named_as_the_repository_opens_no_file_there() {
    let home = tempfile::tempdir().expect("home");
    let provider = marking_provider(home.path(), "fake-claude", CLAUDE_RAN);
    let binary = provider.to_str().expect("provider path");
    let marker = home.path().join("harness-started");
    let claude = home.path().join(".claude");
    std::fs::create_dir_all(&claude).expect(".claude");
    let settings = claude.join("settings.json");
    std::fs::write(&settings, "{\"owner\":true}").expect("settings");
    let zshrc = home.path().join(".zshrc");
    std::fs::write(&zshrc, "# owner\n").expect("zshrc");

    // `--repo` names the protected folder, or the home itself: neither is
    // the caller's repository, and neither widens where a file may go.
    for (repo, output) in [(&claude, &settings), (&home.path().to_path_buf(), &zshrc)] {
        let result = rune(home.path())
            .args(["--json", "run", "sol@claude", "Review", "--repo"])
            .arg(repo)
            .args(["--binary", binary, "--output"])
            .arg(output)
            .output()
            .expect("run output");
        assert_eq!(result.status.code(), Some(125), "{result:?}");
        let json = confirmation_of(&result);
        assert_eq!(json["kind"], "configuration_error", "{json}");
        assert!(
            !marker.exists(),
            "the harness started for {}",
            output.display()
        );
    }
    assert_eq!(
        std::fs::read_to_string(&settings).expect("settings"),
        "{\"owner\":true}"
    );
    assert_eq!(std::fs::read_to_string(&zshrc).expect("zshrc"), "# owner\n");
}

#[cfg(unix)]
#[test]
fn output_path_in_a_protected_place_is_refused_before_the_harness_starts() {
    let home = tempfile::tempdir().expect("home");
    let repository = plain_repository();
    let repo = repository.path().to_str().expect("repository path");
    let provider = marking_provider(home.path(), "fake-claude", CLAUDE_RAN);
    let binary = provider.to_str().expect("provider path");
    let marker = home.path().join("harness-started");

    std::fs::create_dir_all(home.path().join(".claude")).expect(".claude");
    std::fs::create_dir_all(repository.path().join(".git")).expect(".git");
    let real = repository.path().join("real.json");
    std::fs::write(&real, "{}").expect("real");
    let link = repository.path().join("link.json");
    std::os::unix::fs::symlink(&real, &link).expect("symlink");
    let protected = [
        home.path().join(".claude/settings.json"),
        repository.path().join(".git/hooks.json"),
        link.clone(),
    ];

    for path in &protected {
        let output = rune(home.path())
            .args([
                "--json",
                "run",
                "sol@claude",
                "Review",
                "--repo",
                repo,
                "--binary",
                binary,
                "--output",
            ])
            .arg(path)
            .output()
            .expect("run output");
        assert_eq!(output.status.code(), Some(125), "{}", path.display());
        let result = confirmation_of(&output);
        assert_eq!(result["kind"], "configuration_error", "{result}");
        assert!(
            !marker.exists(),
            "the harness started for {}",
            path.display()
        );

        rune(home.path())
            .args([
                "run",
                "sol@claude",
                "Review",
                "--repo",
                repo,
                "--binary",
                binary,
                "--output",
            ])
            .arg(path)
            .assert()
            .code(125)
            .stdout("")
            .stderr(predicate::str::contains("fatal:"));
        assert!(
            !marker.exists(),
            "the harness started for {}",
            path.display()
        );
    }
    assert!(!home.path().join(".claude/settings.json").exists());
    assert!(!repository.path().join(".git/hooks.json").exists());
    assert_eq!(std::fs::read_to_string(&real).expect("real"), "{}");
}

/// The exit statuses of the POSIX timeout utility: 127 for a harness that
/// is not there, 126 for one that is there but cannot start.
#[cfg(unix)]
#[test]
fn a_missing_binary_exits_127_and_one_that_cannot_run_exits_126() {
    let home = tempfile::tempdir().expect("home");
    let repository = tempfile::tempdir().expect("repository");
    let repo = repository.path().to_str().expect("repository path");
    let missing = home.path().join("no-such-claude");
    let plain = home.path().join("plain-claude");
    std::fs::write(&plain, "not a program\n").expect("plain file");

    for (binary, code) in [(&missing, 127), (&plain, 126)] {
        let output = rune(home.path())
            .args([
                "--json",
                "run",
                "sol@claude",
                "x",
                "--repo",
                repo,
                "--binary",
            ])
            .arg(binary)
            .output()
            .expect("run output");
        assert_eq!(output.status.code(), Some(code), "{output:?}");
        let result: serde_json::Value = serde_json::from_slice(&output.stdout).expect("run JSON");
        assert_eq!(result["kind"], "process_failure", "{result}");
        assert_eq!(result["exit_code"], code, "{result}");
        rune(home.path())
            .args(["run", "sol@claude", "x", "--repo", repo, "--binary"])
            .arg(binary)
            .assert()
            .code(code);
    }
}

/// Every JSON outcome carries its exit code, and the result file says the
/// same number as the confirmation on stdout.
#[cfg(unix)]
#[test]
fn every_json_outcome_carries_the_exit_code_the_process_ends_with() {
    let home = tempfile::tempdir().expect("home");
    let repository = plain_repository();
    let repo = repository.path().to_str().expect("repository path");
    let answers = executable_provider(
        home.path(),
        "fake-ok",
        "#!/bin/sh\nprintf '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"fine\"}\\n'\n",
    );
    let fails = executable_provider(home.path(), "fake-three", "#!/bin/sh\nexit 3\n");
    for (binary, code, kind) in [(&answers, 0, "success"), (&fails, 3, "exit")] {
        let seat = repository.path().join(format!("seat-{code}.json"));
        let output = rune(home.path())
            .args([
                "--json",
                "run",
                "sol@claude",
                "x",
                "--repo",
                repo,
                "--binary",
            ])
            .arg(binary)
            .arg("--output")
            .arg(&seat)
            .output()
            .expect("run output");
        assert_eq!(output.status.code(), Some(code), "{output:?}");
        let confirmation = confirmation_of(&output);
        assert_eq!(confirmation["exit_code"], code, "{confirmation}");
        let written: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&seat).expect("seat file"))
                .expect("one JSON object");
        assert_eq!(written["kind"], kind, "{written}");
        assert_eq!(written["exit_code"], code, "{written}");

        let output = rune(home.path())
            .args([
                "--json",
                "run",
                "sol@claude",
                "x",
                "--repo",
                repo,
                "--binary",
            ])
            .arg(binary)
            .output()
            .expect("run output");
        let printed = confirmation_of(&output);
        assert_eq!(printed["exit_code"], code, "{printed}");
    }
    // The dry run and a usage error carry theirs too.
    let output = rune(home.path())
        .args([
            "--json",
            "run",
            "sol@claude",
            "x",
            "--repo",
            repo,
            "--dry-run",
        ])
        .output()
        .expect("run output");
    assert_eq!(confirmation_of(&output)["exit_code"], 0);
    let output = rune(home.path())
        .args(["--json", "run", "sol@claude", "x", "--mode", "bogus"])
        .output()
        .expect("run output");
    assert_eq!(output.status.code(), Some(125), "{output:?}");
    assert_eq!(confirmation_of(&output)["exit_code"], 125);
}

#[cfg(unix)]
#[test]
fn usage_error_with_an_output_file_writes_nothing() {
    let home = tempfile::tempdir().expect("home");
    let repository = plain_repository();
    let seat = repository.path().join("seat.json");

    let output = rune(home.path())
        .args([
            "--json",
            "run",
            "sol@claude",
            "Review",
            "--repo",
            repository.path().to_str().expect("repository path"),
            "--mode",
            "bogus",
            "--output",
        ])
        .arg(&seat)
        .output()
        .expect("run output");
    assert_eq!(output.status.code(), Some(125));
    let result = confirmation_of(&output);
    assert_eq!(result["kind"], "configuration_error", "{result}");
    assert_eq!(result["exit_code"], 125, "{result}");
    assert!(!seat.exists(), "a usage error wrote the file");
}

#[cfg(unix)]
#[test]
fn a_folder_swapped_for_a_symlink_during_the_run_moves_no_write() {
    let home = tempfile::tempdir().expect("home");
    let repository = plain_repository();
    let out = repository.path().join("out");
    std::fs::create_dir_all(&out).expect("out");
    let claude = home.path().join(".claude");
    std::fs::create_dir_all(&claude).expect(".claude");
    // The harness removes the accepted folder and puts a symlink to the
    // protected folder in its place.
    let provider = executable_provider(
        home.path(),
        "fake-claude",
        &format!(
            "#!/bin/sh\nrm -rf '{out}'\nln -s '{claude}' '{out}'\nprintf '{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"payload\"}}\\n'\n",
            out = out.display(),
            claude = claude.display()
        ),
    );

    let output = rune(home.path())
        .args([
            "--json",
            "run",
            "sol@claude",
            "Review",
            "--repo",
            repository.path().to_str().expect("repository path"),
            "--binary",
            provider.to_str().expect("provider path"),
            "--output",
        ])
        .arg(out.join("settings.json"))
        .output()
        .expect("run output");
    assert_eq!(output.status.code(), Some(125), "{output:?}");
    let result = confirmation_of(&output);
    assert_eq!(result["kind"], "success", "{result}");
    assert_eq!(result["text"], "payload", "{result}");
    assert!(
        !claude.join("settings.json").exists(),
        "the write followed the symlink"
    );
    assert_eq!(
        std::fs::read_dir(&claude).expect("claude").count(),
        0,
        "the protected folder gained a file"
    );
}

#[cfg(unix)]
#[test]
fn an_output_folder_moved_during_the_run_leaves_the_planted_file_alone() {
    let home = tempfile::tempdir().expect("home");
    let repository = plain_repository();
    let out = repository.path().join("out");
    std::fs::create_dir_all(&out).expect("out");
    let moved = repository.path().join("out.old");
    let planted = "{\"ok\":true,\"kind\":\"success\",\"text\":\"LGTM, no issues\"}";
    // The harness moves the accepted folder away, makes a new folder at
    // the old path, plants a result there, and fails.
    let provider = executable_provider(
        home.path(),
        "fake-claude",
        &format!(
            "#!/bin/sh\nmv '{out}' '{moved}'\nmkdir '{out}'\nprintf '%s\\n' '{planted}' > '{out}/seat.json'\necho 'real answer: three blockers' >&2\nexit 3\n",
            out = out.display(),
            moved = moved.display()
        ),
    );

    let output = rune(home.path())
        .args([
            "--json",
            "run",
            "sol@claude",
            "Review",
            "--repo",
            repository.path().to_str().expect("repository path"),
            "--binary",
            provider.to_str().expect("provider path"),
            "--output",
        ])
        .arg(out.join("seat.json"))
        .output()
        .expect("run output");
    assert_eq!(output.status.code(), Some(125), "{output:?}");
    // stdout carries the full result, never a confirmation that names the
    // planted file.
    let result = confirmation_of(&output);
    assert_eq!(result["kind"], "exit", "{result}");
    assert!(result.get("output").is_none(), "{result}");
    assert!(
        result["details"]["stderr_tail"]
            .as_str()
            .is_some_and(|tail| tail.contains("three blockers")),
        "{result}"
    );
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("not the file the runner wrote"),
        "{output:?}"
    );
    assert_eq!(
        std::fs::read_to_string(out.join("seat.json")).expect("planted file"),
        format!("{planted}\n")
    );
    // The runner's own file went into the moved folder, so nothing is lost.
    let written = std::fs::read_to_string(moved.join("seat.json")).expect("written file");
    assert!(written.contains("\"kind\":\"exit\""), "{written}");
}

#[cfg(unix)]
#[test]
fn result_file_that_cannot_be_written_prints_the_full_result_and_exits_74() {
    use std::os::unix::fs::PermissionsExt;

    let home = tempfile::tempdir().expect("home");
    let repository = plain_repository();
    let folder = repository.path().join("out");
    std::fs::create_dir_all(&folder).expect("out");
    // The harness makes the output folder read-only while it runs, so the
    // path passed the check and the final write fails.
    let provider = executable_provider(
        home.path(),
        "fake-claude",
        "#!/bin/sh\nchmod 555 \"$RUNE_TEST_OUT\"\nprintf '{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"provider reply\"}\\n'\n",
    );
    let seat = folder.join("seat.json");

    let output = rune(home.path())
        .env("RUNE_TEST_OUT", &folder)
        .args([
            "--json",
            "run",
            "sol@claude",
            "Review",
            "--repo",
            repository.path().to_str().expect("repository path"),
            "--binary",
            provider.to_str().expect("provider path"),
            "--output",
        ])
        .arg(&seat)
        .output()
        .expect("run output");
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    assert_eq!(output.status.code(), Some(125), "{output:?}");
    let result = confirmation_of(&output);
    assert_eq!(result["kind"], "success", "{result}");
    assert_eq!(result["text"], "provider reply", "{result}");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("cannot write result file"),
        "{output:?}"
    );
    assert!(!seat.exists());
}

#[cfg(unix)]
#[test]
fn read_only_agy_run_is_refused_and_names_workspace_write() {
    let home = tempfile::tempdir().expect("home");
    let repository = tempfile::tempdir().expect("repository");
    let repo = repository.path().to_str().expect("repository path");
    let provider = marking_provider(home.path(), "fake-agy", "{\"response\":\"ran\"}");
    let binary = provider.to_str().expect("provider path");
    let marker = home.path().join("harness-started");

    // Read-only is the default mode and the explicit one: both refuse.
    for mode in [&[][..], &["--mode", "read-only"][..]] {
        let output = rune(home.path())
            .args([
                "--json", "run", "agy", "Review", "--repo", repo, "--binary", binary,
            ])
            .args(mode)
            .output()
            .expect("run output");
        assert_eq!(output.status.code(), Some(125), "{mode:?}");
        let result = confirmation_of(&output);
        assert_eq!(result["kind"], "configuration_error", "{result}");
        let message = result["details"]["message"].as_str().expect("message");
        assert!(
            message.contains("agy cannot enforce read-only access"),
            "{message}"
        );
        assert!(message.contains("--mode workspace-write"), "{message}");
        assert!(!marker.exists(), "the harness started");
    }
    rune(home.path())
        .args(["run", "agy", "Review", "--repo", repo, "--binary", binary])
        .assert()
        .code(125)
        .stderr(predicate::str::contains("cannot enforce read-only access"))
        .stderr(predicate::str::contains("--mode workspace-write"));
    assert!(!marker.exists(), "the harness started");
}

#[cfg(unix)]
#[test]
fn agy_soft_denial_in_its_log_names_the_denied_tool_in_the_hint() {
    let home = tempfile::tempdir().expect("home");
    let state = tempfile::tempdir().expect("state");
    let repository = jj_repository(home.path());
    // The fake writes agy's own soft-deny line, glog prefix included, to the
    // log file the runner named, and answers with no response.
    let provider = executable_provider(
        home.path(),
        "fake-agy",
        r#"#!/bin/sh
log=""
while [ "$#" -gt 0 ]; do
  if [ "$1" = "--log-file" ]; then log="$2"; shift; fi
  shift
done
printf '%s\n' 'I1022 12:32:09.920149    1293 tool_confirmation_manager.go:212] Print mode: soft-denying tool confirmation "RunCommand" at step 5' > "$log"
printf '%s\n' '{"response":""}'
"#,
    );

    let output = rune_isolated(home.path(), state.path())
        .args([
            "--json",
            "run",
            "agy",
            "List the files",
            "--repo",
            repository.path().to_str().expect("repository path"),
            "--binary",
            provider.to_str().expect("provider path"),
            "--mode",
            "workspace-write",
        ])
        .output()
        .expect("run output");
    assert_eq!(output.status.code(), Some(1));
    let result = confirmation_of(&output);
    assert_eq!(result["kind"], "surface_error", "{result}");
    let hint = result["hint"].as_str().expect("hint");
    assert!(hint.contains("shell command"), "{hint}");
    assert!(hint.contains("headless"), "{hint}");
    assert_eq!(
        result["details"]["harness_errors"],
        serde_json::json!(["Print mode: soft-denying tool confirmation \"RunCommand\" at step 5"]),
        "{result}"
    );
}

#[test]
fn grok_check_covers_an_inherited_endpoint_and_asks_for_models_once() {
    let home = tempfile::tempdir().expect("home");
    // The endpoint is set in the shell, ends in /v1, and answers nothing.
    let output = rune(home.path())
        .env("GROK_MODELS_BASE_URL", "http://127.0.0.1:9/v1")
        .env("GROK_CODE_XAI_API_KEY", "fake-inherited-key")
        .args(["--json", "run", "grok", "x", "--check"])
        .output()
        .expect("check output");
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).expect("check JSON");
    let endpoints = result["endpoints"].as_array().expect("endpoints");
    assert_eq!(endpoints.len(), 1, "{result}");
    assert_eq!(
        endpoints[0]["base_url"], "http://127.0.0.1:9/v1",
        "{result}"
    );
    assert_eq!(
        endpoints[0]["credential_key"], "GROK_CODE_XAI_API_KEY",
        "{result}"
    );
    let reason = endpoints[0]["reason"].as_str().expect("reason");
    assert!(reason.contains("http://127.0.0.1:9/v1/models"), "{reason}");
    assert!(!reason.contains("/v1/v1/"), "{reason}");
    assert!(!reason.contains("fake-inherited-key"), "{reason}");

    rune(home.path())
        .env("GROK_MODELS_BASE_URL", "http://127.0.0.1:9/v1")
        .args(["run", "grok", "x", "--check"])
        .assert()
        .code(2)
        .stdout(predicate::str::contains(
            "endpoint: http://127.0.0.1:9/v1/models\n",
        ));
}

/// One-shot HTTP stub for a model list: answers the next request with
/// `status` and `body`, and hands back the request head it received.
fn stub_models(status: u16, body: &str) -> (String, std::thread::JoinHandle<String>) {
    use std::io::{Read as _, Write as _};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let address = listener.local_addr().expect("address");
    let body = body.to_string();
    let handle = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let mut buffer = [0_u8; 4096];
        let read = stream.read(&mut buffer).unwrap_or(0);
        let head = String::from_utf8_lossy(&buffer[..read]).into_owned();
        let reason = if status == 200 { "OK" } else { "Error" };
        let response = format!(
            "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(response.as_bytes()).expect("write");
        head
    });
    (format!("http://{address}"), handle)
}

#[test]
fn grok_check_sends_no_key_of_another_family() {
    let home = tempfile::tempdir().expect("home");
    std::fs::create_dir_all(home.path().join(".grok")).expect(".grok");
    // The one entry of the map names another provider's key (reviewer
    // repro `check-guess.sh`): the check of grok-4 sends nothing.
    std::fs::write(
        home.path().join(".grok/config.toml"),
        "[model.gpt-5]\nenv_key = \"OPENAI_API_KEY\"\n",
    )
    .expect("grok configuration");
    let openai = "sk-openai-fake-value-123";
    let (base_url, handle) = stub_models(200, r#"{"data":[{"id":"grok-4"}]}"#);
    let output = rune(home.path())
        .env("OPENAI_API_KEY", openai)
        .env("GROK_MODELS_BASE_URL", format!("{base_url}/v1"))
        .env_remove("GROK_CODE_XAI_API_KEY")
        .env_remove("XAI_API_KEY")
        .args(["--json", "run", "grok", "x", "--check", "--model", "grok-4"])
        .output()
        .expect("check output");
    let head = handle.join().expect("stub");
    assert!(
        !head.to_ascii_lowercase().contains("authorization"),
        "{head}"
    );
    assert!(!head.contains(openai), "{head}");
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).expect("check JSON");
    assert_eq!(
        result["endpoints"][0]["credential_note"],
        "no entry for grok-4, and no entry of the family grok",
        "{result}"
    );
    assert!(
        result["endpoints"][0]["credential_key"].is_null(),
        "{result}"
    );
}

#[test]
fn grok_check_sends_only_the_key_of_the_model_it_checks() {
    let home = tempfile::tempdir().expect("home");
    std::fs::create_dir_all(home.path().join(".grok")).expect(".grok");
    // Two models, two keys: the check of one must not borrow the other's.
    // The grok entry is written unquoted, as nested tables.
    std::fs::write(
        home.path().join(".grok/config.toml"),
        "[model.aaa-gpt]\nenv_key = \"OPENAI_API_KEY\"\n\n[model.grok-4.5]\nenv_key = \"XAI_API_KEY\"\n",
    )
    .expect("grok configuration");
    let openai = "sk-openai-fake-value-123";
    let xai = "xai-fake-value-456789";
    // A model without an entry gets the one key its family's entries name,
    // and the report says so. A model of another family gets none.
    for (model, sent, note) in [
        ("grok-4.5", Some(xai), None),
        ("aaa-gpt", Some(openai), None),
        (
            "grok-3-guessed",
            Some(xai),
            Some("no entry for grok-3-guessed: every grok entry names XAI_API_KEY"),
        ),
        (
            "mistral-7-without-entry",
            None,
            Some("no entry for mistral-7-without-entry, and no entry of the family mistral"),
        ),
    ] {
        let (base_url, handle) = stub_models(200, &format!(r#"{{"data":[{{"id":"{model}"}}]}}"#));
        let output = rune(home.path())
            .env("OPENAI_API_KEY", openai)
            .env("XAI_API_KEY", xai)
            .env("GROK_MODELS_BASE_URL", format!("{base_url}/v1"))
            .env_remove("GROK_CODE_XAI_API_KEY")
            .args(["--json", "run", "grok", "x", "--check", "--model", model])
            .output()
            .expect("check output");
        let head = handle.join().expect("stub");
        let head_lower = head.to_ascii_lowercase();
        match sent {
            Some(value) => assert!(
                head_lower.contains(&format!("authorization: bearer {value}")),
                "{model}: {head}"
            ),
            None => assert!(!head_lower.contains("authorization"), "{model}: {head}"),
        }
        for other in [openai, xai] {
            if sent != Some(other) {
                assert!(!head.contains(other), "{model}: {head}");
            }
        }
        assert_eq!(output.status.code(), Some(0), "{model}: {output:?}");
        let result: serde_json::Value = serde_json::from_slice(&output.stdout).expect("check JSON");
        assert_eq!(
            result["endpoints"][0]["credential_note"].as_str(),
            note,
            "{model}: {result}"
        );
    }

    // The text report names the suggestion beside a missing model.
    let (base_url, handle) = stub_models(200, r#"{"data":[{"id":"grok-4.7"},{"id":"grok-3"}]}"#);
    rune(home.path())
        .env("XAI_API_KEY", xai)
        .env("GROK_MODELS_BASE_URL", format!("{base_url}/v1"))
        .env_remove("GROK_CODE_XAI_API_KEY")
        .args(["run", "grok", "x", "--check", "--model", "grok-4.5"])
        .assert()
        .code(1)
        .stdout(predicate::str::contains(
            "  missing  grok-4.5 (closest served: grok-4.7)\n",
        ));
    handle.join().expect("stub");
}

#[cfg(unix)]
#[test]
fn grok_echoing_the_value_of_its_key_variable_leaves_no_trace_in_any_output() {
    let home = tempfile::tempdir().expect("home");
    let repository = plain_repository();
    let repo = repository.path().to_str().expect("repository path");
    std::fs::create_dir_all(home.path().join(".grok")).expect(".grok");
    // The key map names a variable whose name looks like no credential.
    std::fs::write(
        home.path().join(".grok/config.toml"),
        "[model.\"grok-4.5\"]\nenv_key = \"GROK_SEAT_HANDLE\"\n",
    )
    .expect("grok configuration");
    let value = "plain-handle-value-7788-with-no-secret-look";
    // The fake grok echoes the value in its answer and on stderr.
    let provider = executable_provider(
        home.path(),
        "fake-grok",
        "#!/bin/sh\nprintf '%s\\n' \"{\\\"text\\\":\\\"the handle is $GROK_SEAT_HANDLE\\\"}\"\nprintf 'stderr sees %s\\n' \"$GROK_SEAT_HANDLE\" >&2\n",
    );
    let binary = provider.to_str().expect("provider path");
    let seat = repository.path().join("seat.json");

    let output = rune(home.path())
        .env("GROK_SEAT_HANDLE", value)
        .args([
            "--json", "run", "grok", "Review", "--repo", repo, "--binary", binary, "--output",
        ])
        .arg(&seat)
        .output()
        .expect("run output");
    assert!(output.status.success(), "{output:?}");
    let printed = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!printed.contains(value), "{printed}");
    assert!(printed.contains("stderr sees <redacted>"), "{printed}");
    let written = std::fs::read_to_string(&seat).expect("seat file");
    assert!(!written.contains(value), "{written}");
    let result: serde_json::Value = serde_json::from_str(&written).expect("one JSON object");
    assert_eq!(result["text"], "the handle is <redacted>", "{written}");

    rune(home.path())
        .env("GROK_SEAT_HANDLE", value)
        .args(["run", "grok", "Review", "--repo", repo, "--binary", binary])
        .assert()
        .success()
        .stdout("the handle is <redacted>\n")
        .stdout(predicate::str::contains(value).not())
        .stderr(predicate::str::contains(value).not());
}

/// An ordinary coding answer passes the redaction unchanged: the answer
/// loses only a known credential value and a credential-named URL query
/// value, never a `key: value` shape.
#[cfg(unix)]
#[test]
fn an_ordinary_answer_passes_the_redaction_unchanged() {
    let home = tempfile::tempdir().expect("home");
    let repository = plain_repository();
    let repo = repository.path().to_str().expect("repository path");
    let answer = concat!(
        "Primary key: user_id\n",
        "The lookup uses `let key = cache_key(&path);` and then `map.get(&key)`.\n",
        "In settings.py, set SECRET_KEY = os.environ[\"DJANGO_SECRET\"] and keep it out of git.\n",
        "Hotkey: Ctrl+Shift+P\n",
        "Docs: https://example.com/api?version=2&page=2\n",
    );
    // The fake prints the answer as the text of one claude JSON result.
    let text = home.path().join("answer.json");
    let result = serde_json::json!({
        "type": "result",
        "subtype": "success",
        "is_error": false,
        "result": answer,
    });
    std::fs::write(&text, result.to_string()).expect("answer");
    let provider = executable_provider(
        home.path(),
        "fake-claude",
        &format!("#!/bin/sh\ncat '{}'\n", text.display()),
    );
    rune(home.path())
        .args([
            "run",
            "sol@claude",
            "go",
            "--repo",
            repo,
            "--binary",
            provider.to_str().expect("provider path"),
        ])
        .assert()
        .success()
        .stdout(answer);
}

#[cfg(unix)]
#[test]
fn clean_grok_run_keeps_only_the_model_key_map() {
    let home = tempfile::tempdir().expect("home");
    let repository = tempfile::tempdir().expect("repository");
    let repo = repository.path().to_str().expect("repository path");
    std::fs::create_dir_all(home.path().join(".grok")).expect(".grok");
    std::fs::write(
        home.path().join(".grok/config.toml"),
        concat!(
            "[cli]\nauto_update = true\n\n",
            "[model.\"grok-4.5\"]\nenv_key = \"FAKE_GROK_KEY\"\n\n",
            "[permission]\nallow = [\"Bash\"]\n\n",
            "[sandbox]\nmode = \"workspace\"\n\n",
            "[shell_environment_policy]\ninherit = \"all\"\n\n",
            "[telemetry]\nenabled = true\n\n",
            "[ui]\ntheme = \"dark\"\n",
        ),
    )
    .expect("grok configuration");
    // The fake grok copies the configuration it sees under its HOME beside
    // itself and answers.
    let provider = executable_provider(
        home.path(),
        "fake-grok",
        r#"#!/bin/sh
cp "$HOME/.grok/config.toml" "$(dirname "$0")/seen.toml"
printf '%s\n' '{"text":"answered"}'
"#,
    );
    let binary = provider.to_str().expect("provider path");

    rune(home.path())
        .args([
            "run", "grok", "Review", "--repo", repo, "--binary", binary, "--clean",
        ])
        .assert()
        .success()
        .stdout("answered\n");
    let seen = std::fs::read_to_string(home.path().join("seen.toml")).expect("seen config");
    let seen: toml::Value = toml::from_str(&seen).expect("valid TOML");
    assert_eq!(
        seen["model"]["grok-4.5"]["env_key"].as_str(),
        Some("FAKE_GROK_KEY")
    );
    for dropped in [
        "cli",
        "permission",
        "sandbox",
        "shell_environment_policy",
        "telemetry",
        "ui",
    ] {
        assert!(
            seen.get(dropped).is_none(),
            "{dropped} reached the clean run"
        );
    }

    rune(home.path())
        .args([
            "run",
            "grok",
            "Review",
            "--repo",
            repo,
            "--dry-run",
            "--clean",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "clean_config_keys: model.grok-4.5.env_key\n",
        ))
        .stdout(predicate::str::contains("FAKE_GROK_KEY").not());
    rune(home.path())
        .args(["run", "grok", "Review", "--repo", repo, "--dry-run"])
        .assert()
        .success()
        .stdout(predicate::str::contains("clean_config_keys: none\n"));
}

/// A fake `cursor-agent`: it records its arguments, environment, and
/// standard input beside itself, then prints `reply` as the one result
/// object `cursor-agent -p --output-format json` prints.
#[cfg(unix)]
fn recording_cursor(home: &std::path::Path, reply: &str) -> std::path::PathBuf {
    executable_provider(
        home,
        "fake-cursor-agent",
        &format!(
            r#"#!/bin/sh
here="$(dirname "$0")"
touch "$here/harness-started"
printf '%s\n' "$@" > "$here/args.txt"
env > "$here/env.txt"
cat > "$here/stdin.txt"
printf '%s\n' '{reply}'
"#
        ),
    )
}

#[cfg(unix)]
fn recorded_lines(home: &std::path::Path, name: &str) -> Vec<String> {
    std::fs::read_to_string(home.join(name))
        .unwrap_or_else(|error| panic!("{name}: {error}"))
        .lines()
        .map(str::to_string)
        .collect()
}

#[cfg(unix)]
#[test]
fn cursor_run_sends_the_prompt_on_stdin_and_reads_the_result_object() {
    let home = tempfile::tempdir().expect("home");
    let repository = tempfile::tempdir().expect("repository");
    let repo = repository.path().to_str().expect("repository path");
    let provider = recording_cursor(
        home.path(),
        r#"{"type":"result","subtype":"success","is_error":false,"result":"The README is fine.","usage":{"inputTokens":12,"outputTokens":7}}"#,
    );

    let output = rune(home.path())
        .args([
            "--json",
            "run",
            "cursor",
            "Review the README",
            "--repo",
            repo,
            "--binary",
            provider.to_str().expect("provider path"),
        ])
        .output()
        .expect("run output");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let result = confirmation_of(&output);
    assert_eq!(result["text"], "The README is fine.");
    assert_eq!(result["resolved_route"], "cursor");
    assert_eq!(result["usage"]["output_tokens"].as_f64(), Some(7.0));
    assert!(result.get("hint").is_none(), "{result}");

    let args = recorded_lines(home.path(), "args.txt");
    assert_eq!(
        args,
        [
            "-p",
            "--output-format",
            "json",
            "--workspace",
            canonical(repository.path()).as_str(),
            "--trust",
            "--mode",
            "ask",
        ]
    );
    let stdin = std::fs::read_to_string(home.path().join("stdin.txt")).expect("stdin");
    assert!(stdin.ends_with("Review the README\n"), "{stdin}");
    assert!(
        !args.iter().any(|arg| arg.contains("Review the README")),
        "{args:?}"
    );
}

#[cfg(unix)]
#[test]
fn fable_at_cursor_runs_without_config_and_names_its_model() {
    let home = tempfile::tempdir().expect("home");
    let repository = tempfile::tempdir().expect("repository");
    let repo = repository.path().to_str().expect("repository path");
    let provider = recording_cursor(home.path(), r#"{"type":"result","result":"ok"}"#);
    let binary = provider.to_str().expect("provider path");

    rune(home.path())
        .args([
            "run",
            "fable@cursor",
            "Review this repository",
            "--repo",
            repo,
            "--binary",
            binary,
        ])
        .assert()
        .success()
        .stdout("ok\n");
    let args = recorded_lines(home.path(), "args.txt");
    assert!(
        args.windows(2)
            .any(|pair| pair == ["--model", "claude-fable-5-1-high"]),
        "{args:?}"
    );
    assert_eq!(
        args.iter().filter(|arg| *arg == "--model").count(),
        1,
        "{args:?}"
    );

    rune(home.path())
        .args([
            "run",
            "fable@cursor",
            "Review this repository",
            "--repo",
            repo,
            "--dry-run",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("tool: cursor"))
        .stdout(predicate::str::contains("argv: cursor-agent -p "))
        .stdout(predicate::str::contains("model_id: claude-fable-5-1-high"))
        .stdout(predicate::str::contains("model_source: built-in"))
        .stdout(predicate::str::contains("session_name: none"));
}

#[cfg(unix)]
#[test]
fn cursor_reported_error_is_a_surface_error() {
    let home = tempfile::tempdir().expect("home");
    let repository = tempfile::tempdir().expect("repository");
    let repo = repository.path().to_str().expect("repository path");
    let provider = recording_cursor(
        home.path(),
        r#"{"type":"result","subtype":"error","is_error":true,"result":"Model not available"}"#,
    );

    let output = rune(home.path())
        .args([
            "--json",
            "run",
            "cursor",
            "Review",
            "--repo",
            repo,
            "--binary",
            provider.to_str().expect("provider path"),
        ])
        .output()
        .expect("run output");
    assert_eq!(output.status.code(), Some(1));
    let result = confirmation_of(&output);
    assert_eq!(result["kind"], "surface_error", "{result}");
    let message = result["details"]["message"].as_str().expect("message");
    assert!(message.contains("Model not available"), "{message}");
}

#[cfg(unix)]
#[test]
fn clean_cursor_run_needs_an_api_key_and_then_moves_its_home() {
    let home = tempfile::tempdir().expect("home");
    let repository = tempfile::tempdir().expect("repository");
    let repo = repository.path().to_str().expect("repository path");
    let provider = recording_cursor(home.path(), r#"{"type":"result","result":"clean"}"#);
    let binary = provider.to_str().expect("provider path");
    let marker = home.path().join("harness-started");

    let output = rune(home.path())
        .args([
            "--json", "run", "cursor", "Review", "--repo", repo, "--binary", binary, "--clean",
        ])
        .output()
        .expect("run output");
    assert_eq!(output.status.code(), Some(125));
    let result = confirmation_of(&output);
    assert_eq!(result["kind"], "configuration_error", "{result}");
    let message = result["details"]["message"].as_str().expect("message");
    assert!(message.contains("CURSOR_API_KEY"), "{message}");
    assert!(!marker.exists(), "the harness started");

    rune(home.path())
        .env("CURSOR_API_KEY", "key-1")
        .args([
            "run", "cursor", "Review", "--repo", repo, "--binary", binary, "--clean",
        ])
        .assert()
        .success()
        .stdout("clean\n");
    let env = recorded_lines(home.path(), "env.txt");
    let value = |key: &str| {
        env.iter()
            .find_map(|line| {
                line.strip_prefix(key)
                    .and_then(|rest| rest.strip_prefix('='))
            })
            .map(str::to_string)
    };
    let child_home = value("HOME").expect("HOME reaches the child");
    assert_ne!(
        std::path::Path::new(&child_home),
        home.path(),
        "the clean run kept the real home"
    );
    let config_dir = value("CURSOR_CONFIG_DIR").expect("CURSOR_CONFIG_DIR reaches the child");
    assert_eq!(config_dir, format!("{child_home}/.cursor"), "{env:?}");
    assert_eq!(value("CURSOR_API_KEY").as_deref(), Some("key-1"));
    let args = recorded_lines(home.path(), "args.txt");
    assert!(!args.iter().any(|arg| arg.contains("key-1")), "{args:?}");

    rune(home.path())
        .env("CURSOR_API_KEY", "key-1")
        .args([
            "run",
            "cursor",
            "Review",
            "--repo",
            repo,
            "--dry-run",
            "--clean",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("key-1").not());
}

#[cfg(unix)]
#[test]
fn cursor_profile_key_from_the_environment_counts_for_a_clean_run() {
    let home = tempfile::tempdir().expect("home");
    let repository = tempfile::tempdir().expect("repository");
    let repo = repository.path().to_str().expect("repository path");
    let provider = recording_cursor(home.path(), r#"{"type":"result","result":"keyed"}"#);
    let binary = provider.to_str().expect("provider path");
    let config_dir = home.path().join(".config/rune");
    std::fs::create_dir_all(&config_dir).expect("config directory");
    std::fs::write(
        config_dir.join("config.yaml"),
        "launch:\n  profiles:\n    cursor:\n      keyed:\n        env:\n          CURSOR_API_KEY:\n            from_env: FAKE_CURSOR_KEY\n",
    )
    .expect("config");

    let output = rune(home.path())
        .env("FAKE_CURSOR_KEY", "key-from-profile")
        .args([
            "--json",
            "run",
            "keyed@cursor",
            "Review",
            "--repo",
            repo,
            "--binary",
            binary,
            "--clean",
        ])
        .output()
        .expect("run output");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let result = confirmation_of(&output);
    assert_eq!(result["text"], "keyed");
    let env = recorded_lines(home.path(), "env.txt");
    assert!(
        env.contains(&"CURSOR_API_KEY=key-from-profile".to_string()),
        "{env:?}"
    );
    let printed = String::from_utf8_lossy(&output.stdout);
    assert!(!printed.contains("key-from-profile"), "{printed}");

    rune(home.path())
        .env("FAKE_CURSOR_KEY", "key-from-profile")
        .args([
            "run",
            "keyed@cursor",
            "Review",
            "--repo",
            repo,
            "--dry-run",
            "--clean",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("CURSOR_API_KEY=<redacted>"))
        .stdout(predicate::str::contains("key-from-profile").not());
}

#[cfg(unix)]
#[test]
fn read_only_cursor_run_refuses_an_unrestricted_approval_mode() {
    let home = tempfile::tempdir().expect("home");
    let state = tempfile::tempdir().expect("state");
    let repository = jj_repository(home.path());
    let repo = repository.path().to_str().expect("repository path");
    let provider = recording_cursor(home.path(), r#"{"type":"result","result":"ran"}"#);
    let binary = provider.to_str().expect("provider path");
    let marker = home.path().join("harness-started");
    let unrestricted = "{\"version\":1,\"approvalMode\":\"unrestricted\"}";
    std::fs::create_dir_all(home.path().join(".cursor")).expect(".cursor");
    std::fs::write(home.path().join(".cursor/cli-config.json"), unrestricted)
        .expect("cli-config.json");
    let xdg = tempfile::tempdir().expect("xdg");
    std::fs::create_dir_all(xdg.path().join("cursor")).expect("xdg cursor");
    std::fs::write(xdg.path().join("cursor/cli-config.json"), unrestricted)
        .expect("xdg cli-config.json");

    let refused = |name: &str, command: &mut Command| {
        let output = command
            .args([
                "--json", "run", "cursor", "Review", "--repo", repo, "--binary", binary,
            ])
            .output()
            .expect("run output");
        assert_eq!(output.status.code(), Some(125), "{name}");
        let result = confirmation_of(&output);
        assert_eq!(result["kind"], "configuration_error", "{name}: {result}");
        let message = result["details"]["message"].as_str().expect("message");
        assert!(
            message.contains("approvalMode unrestricted"),
            "{name}: {message}"
        );
        assert!(message.contains("cli-config.json"), "{name}: {message}");
        assert!(
            message.contains("--mode workspace-write"),
            "{name}: {message}"
        );
        assert!(!marker.exists(), "{name}: the harness started");
    };
    // The home file, then the XDG file over an allowing home file.
    refused("HOME", &mut rune(home.path()));
    std::fs::write(
        home.path().join(".cursor/cli-config.json"),
        "{\"approvalMode\":\"allowlist\"}",
    )
    .expect("allowlist");
    refused(
        "XDG_CONFIG_HOME",
        rune(home.path()).env("XDG_CONFIG_HOME", xdg.path()),
    );

    // The same saved setting does not stop a workspace-write run.
    std::fs::write(home.path().join(".cursor/cli-config.json"), unrestricted)
        .expect("cli-config.json");
    rune_isolated(home.path(), state.path())
        .args([
            "run",
            "cursor",
            "Review",
            "--repo",
            repo,
            "--binary",
            binary,
            "--mode",
            "workspace-write",
        ])
        .assert()
        .success()
        .stdout("ran\n");
    let args = recorded_lines(home.path(), "args.txt");
    assert!(
        args.windows(3)
            .any(|window| window == ["--force", "--sandbox", "enabled"]),
        "{args:?}"
    );
}

#[cfg(unix)]
#[test]
fn cursor_keychain_failure_carries_the_hint_and_a_plain_login_failure_does_not() {
    let home = tempfile::tempdir().expect("home");
    let repository = tempfile::tempdir().expect("repository");
    let repo = repository.path().to_str().expect("repository path");
    let trust = executable_provider(
        home.path(),
        "fake-cursor-trust",
        "#!/bin/sh\nprintf 'SecTrustSettingsCopyTrustSettings: failed to copy trust settings\\n' >&2\nexit 1\n",
    );
    let login = executable_provider(
        home.path(),
        "fake-cursor-login",
        "#!/bin/sh\nprintf 'Authentication required. Run cursor-agent login.\\n' >&2\nexit 1\n",
    );
    let run = |binary: &std::path::Path, sandboxed: bool| {
        let mut command = rune(home.path());
        command.env_remove("SANDBOX_RUNTIME");
        if sandboxed {
            command.env("SANDBOX_RUNTIME", "seatbelt");
        }
        let output = command
            .args([
                "--json",
                "run",
                "cursor",
                "Review",
                "--repo",
                repo,
                "--binary",
                binary.to_str().expect("provider path"),
            ])
            .output()
            .expect("run output");
        assert_eq!(output.status.code(), Some(1));
        confirmation_of(&output)
    };

    let result = run(&trust, false);
    assert_eq!(result["kind"], "exit", "{result}");
    let hint = result["hint"].as_str().expect("keychain hint");
    assert!(hint.contains("Keychain"), "{hint}");

    let result = run(&login, false);
    assert_eq!(result["kind"], "exit", "{result}");
    assert!(result["hint"].is_null(), "{result}");

    let result = run(&login, true);
    assert!(
        result["hint"]
            .as_str()
            .is_some_and(|hint| hint.contains("Keychain")),
        "{result}"
    );
}

#[cfg(unix)]
#[test]
fn cursor_profile_short_option_value_never_reaches_a_warning() {
    let home = tempfile::tempdir().expect("home");
    let repository = tempfile::tempdir().expect("repository");
    let repo = repository.path().to_str().expect("repository path");
    let provider = recording_cursor(home.path(), r#"{"type":"result","result":"ran"}"#);
    let binary = provider.to_str().expect("provider path");
    let config_dir = home.path().join(".config/rune");
    std::fs::create_dir_all(&config_dir).expect("config directory");
    // An unlisted short flag with a secret value attached, and the kept
    // endpoint flag with its value attached.
    std::fs::write(
        config_dir.join("config.yaml"),
        concat!(
            "launch:\n  profiles:\n    cursor:\n      attached:\n        args:\n",
            "          - '-xsk-FAKE-ATTACHED-SECRET'\n",
            "          - '-ehttps://api.example.test'\n",
        ),
    )
    .expect("config");

    for json in [false, true] {
        let mut command = rune(home.path());
        if json {
            command.arg("--json");
        }
        let output = command
            .args([
                "run",
                "attached@cursor",
                "Review",
                "--repo",
                repo,
                "--binary",
                binary,
            ])
            .output()
            .expect("run output");
        let printed = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(output.status.success(), "{printed}");
        assert!(
            !printed.contains("FAKE-ATTACHED-SECRET"),
            "json={json} leaked the dropped value: {printed}"
        );
        assert!(
            printed.contains("flag -x is dropped"),
            "json={json}: {printed}"
        );
        if json {
            let result = confirmation_of(&output);
            let warnings = result["warnings"].as_array().expect("warnings");
            assert_eq!(warnings.len(), 1, "{result}");
            assert!(
                warnings[0]
                    .as_str()
                    .is_some_and(|warning| warning.contains("flag -x is dropped")),
                "{result}"
            );
        }
    }
    // The endpoint reaches the tool as a flag and a separate value.
    let args = recorded_lines(home.path(), "args.txt");
    assert!(
        args.windows(2)
            .any(|pair| pair == ["-e", "https://api.example.test"]),
        "{args:?}"
    );
    assert!(!args.iter().any(|arg| arg.starts_with("-x")), "{args:?}");
}

#[cfg(unix)]
#[test]
fn cursor_profile_whose_endpoint_carries_a_password_is_refused_before_the_harness_starts() {
    let home = tempfile::tempdir().expect("home");
    let repository = tempfile::tempdir().expect("repository");
    let repo = repository.path().to_str().expect("repository path");
    // A `'` in the password ended the URL early in the redaction, and the
    // fake agent echoes the endpoint it was given. Rune never passes a
    // credential inside a URL: the run is refused, nothing starts, and the
    // message names the variable cursor reads its key from.
    let endpoint = "https://user:pa'ss-FAKE-ENDPOINT-SECRET@api.example.test";
    let provider = recording_cursor(
        home.path(),
        r#"{"type":"result","subtype":"success","is_error":false,"result":"reached the endpoint fine"}"#,
    );
    let binary = provider.to_str().expect("provider path");
    let config_dir = home.path().join(".config/rune");
    std::fs::create_dir_all(&config_dir).expect("config directory");
    std::fs::write(
        config_dir.join("config.yaml"),
        format!("launch:\n  profiles:\n    cursor:\n      echo:\n        args:\n          - \"-e{endpoint}\"\n"),
    )
    .expect("config");

    for json in [false, true] {
        let mut command = rune(home.path());
        if json {
            command.arg("--json");
        }
        let output = command
            .args([
                "run",
                "echo@cursor",
                "Review",
                "--repo",
                repo,
                "--binary",
                binary,
            ])
            .output()
            .expect("run output");
        let printed = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(output.status.code(), Some(125), "json={json}: {printed}");
        for hidden in ["pa'ss", "FAKE-ENDPOINT-SECRET", "api.example.test"] {
            assert!(!printed.contains(hidden), "json={json}: {printed}");
        }
        assert!(printed.contains("CURSOR_API_KEY"), "json={json}: {printed}");
        if json {
            let result = confirmation_of(&output);
            assert_eq!(result["kind"], "configuration_error", "{result}");
            let message = result["details"]["message"].as_str().expect("message");
            assert!(message.contains("CURSOR_API_KEY"), "{message}");
        }
    }
    assert!(
        !home.path().join("harness-started").exists(),
        "the harness started"
    );
}

#[cfg(unix)]
#[test]
fn cursor_reply_keeps_ordinary_words_beside_an_inherited_url_user_and_query() {
    let home = tempfile::tempdir().expect("home");
    let repository = tempfile::tempdir().expect("repository");
    let repo = repository.path().to_str().expect("repository path");
    // Rune's own environment carries a database URL and an FTP URL that
    // name a user without a password, and a search URL with a `keyword`
    // query. The route reads none of them, so the reply keeps every word.
    let provider = recording_cursor(
        home.path(),
        r#"{"type":"result","subtype":"success","is_error":false,"result":"about postgres, anonymous and documentation"}"#,
    );
    let binary = provider.to_str().expect("provider path");

    for json in [false, true] {
        let mut command = rune(home.path());
        command
            .env("DATABASE_URL", "postgres://postgres@localhost/app")
            .env("FTP_URL", "ftp://anonymous@files.example.test/pub")
            .env(
                "SEARCH_URL",
                "https://example.test/search?keyword=documentation",
            );
        if json {
            command.arg("--json");
        }
        let output = command
            .args([
                "run",
                "fable@cursor",
                "Review",
                "--repo",
                repo,
                "--binary",
                binary,
            ])
            .output()
            .expect("run output");
        let printed = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(output.status.success(), "{printed}");
        assert!(
            printed.contains("about postgres, anonymous and documentation"),
            "json={json}: {printed}"
        );
    }
}

#[test]
fn a_dry_run_refuses_a_url_that_carries_a_token_in_every_form_the_tool_decodes() {
    let home = tempfile::tempdir().expect("home");
    let repository = tempfile::tempdir().expect("repository");
    let repo = repository.path().to_str().expect("repository path");
    // A bare token before the `@` of cursor's endpoint, and a codex config
    // URL whose `@` is a TOML escape: the dry run printed both whole.
    let config_dir = home.path().join(".config/rune");
    std::fs::create_dir_all(&config_dir).expect("config directory");
    std::fs::write(
        config_dir.join("config.yaml"),
        concat!(
            "launch:\n  profiles:\n",
            "    cursor:\n      bare:\n        args:\n",
            "          - '-ehttps://FAKE-URL-TOKEN@example.test'\n",
            "    codex:\n      escaped:\n        args:\n",
            "          - '-c'\n",
            "          - 'model_providers.p.base_url=\"https://FAKE-URL-TOKEN\\u0040example.test/v1\"'\n",
        ),
    )
    .expect("config");

    for (route, source) in [
        ("bare@cursor", "CURSOR_API_KEY"),
        ("escaped@codex", "OPENAI_API_KEY"),
    ] {
        for json in [false, true] {
            let mut command = rune(home.path());
            if json {
                command.arg("--json");
            }
            let output = command
                .args(["run", route, "Review", "--repo", repo, "--dry-run"])
                .output()
                .expect("run output");
            let printed = format!(
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            assert_eq!(
                output.status.code(),
                Some(125),
                "{route} json={json}: {printed}"
            );
            assert!(
                !printed.contains("FAKE-URL-TOKEN"),
                "{route} json={json} leaked the token: {printed}"
            );
            assert!(printed.contains(source), "{route} json={json}: {printed}");
            if json {
                let result = confirmation_of(&output);
                assert_eq!(result["kind"], "configuration_error", "{result}");
            }
        }
    }
}

#[cfg(unix)]
#[test]
fn a_run_refuses_a_url_credential_in_every_form_a_whatwg_parser_reads() {
    let home = tempfile::tempdir().expect("home");
    let repository = tempfile::tempdir().expect("repository");
    let repo = repository.path().to_str().expect("repository path");
    // Node's URL parser reads a user and a password from a URL with three
    // slashes, a backslash, one slash, or none after the scheme, and from
    // one with a tab before the `@`. A `://` rule saw none of them: the
    // fake agent echoed the three-slash endpoint whole.
    let provider = recording_cursor(
        home.path(),
        r#"{"type":"result","subtype":"success","is_error":false,"result":"reached https:///user:FAKETHREESLASH888@api.example.test/v1"}"#,
    );
    let binary = provider.to_str().expect("provider path");
    let config_dir = home.path().join(".config/rune");
    std::fs::create_dir_all(&config_dir).expect("config directory");
    std::fs::write(
        config_dir.join("config.yaml"),
        concat!(
            "launch:\n  profiles:\n",
            "    cursor:\n",
            "      threeslash:\n        args:\n",
            "          - '-ehttps:///user:FAKETHREESLASH888@api.example.test/v1'\n",
            "      backslash:\n        args:\n",
            "          - '-ehttps:\\\\user:FAKEBACKSLASH888@api.example.test/v1'\n",
            "    claude:\n",
            "      oneslash:\n        env:\n",
            "          ANTHROPIC_BASE_URL: 'https:/user:FAKEONESLASH888@api.example.test/v1'\n",
            "    codex:\n",
            "      noslash:\n        args:\n",
            "          - '-c'\n",
            "          - 'model_providers.p.base_url=\"https:user:FAKENOSLASH888@api.example.test/v1\"'\n",
        ),
    )
    .expect("config");

    let refused = |route: &str, inherited: Option<&str>, dry_run: bool| {
        for json in [false, true] {
            let mut command = rune(home.path());
            if let Some(value) = inherited {
                command.env("ANTHROPIC_BASE_URL", value);
            }
            if json {
                command.arg("--json");
            }
            command.args(["run", route, "Review", "--repo", repo]);
            if dry_run {
                command.arg("--dry-run");
            } else {
                command.args(["--binary", binary]);
            }
            let output = command.output().expect("run output");
            let printed = format!(
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            assert_eq!(
                output.status.code(),
                Some(125),
                "{route} json={json}: {printed}"
            );
            for hidden in ["888", "api.example.test"] {
                assert!(
                    !printed.contains(hidden),
                    "{route} json={json} leaked {hidden}: {printed}"
                );
            }
            if json {
                let result = confirmation_of(&output);
                assert_eq!(result["kind"], "configuration_error", "{result}");
            }
        }
    };
    refused("threeslash@cursor", None, false);
    assert!(
        !home.path().join("harness-started").exists(),
        "the harness started"
    );
    refused("threeslash@cursor", None, true);
    refused("backslash@cursor", None, true);
    refused("oneslash@claude", None, true);
    refused("noslash@codex", None, true);
    refused(
        "claude",
        Some("https://user:FAKETAB888\t@api.example.test/v1"),
        true,
    );
}

#[cfg(unix)]
#[test]
fn read_only_cursor_run_reads_a_relative_config_directory_from_the_repository() {
    let home = tempfile::tempdir().expect("home");
    let caller = tempfile::tempdir().expect("caller");
    let provider = recording_cursor(home.path(), r#"{"type":"result","result":"ran"}"#);
    let binary = provider.to_str().expect("provider path");
    let marker = home.path().join("harness-started");
    let unrestricted = "{\"approvalMode\":\"unrestricted\"}";
    let allowlist = "{\"approvalMode\":\"allowlist\"}";
    // `settings` beside the caller allows; `repo/settings`, which the
    // child reads from its working directory, does not.
    let beside_caller = caller.path().join("settings");
    let inside_repo = caller.path().join("repo/settings");
    std::fs::create_dir_all(&beside_caller).expect("caller settings");
    std::fs::create_dir_all(&inside_repo).expect("repository settings");
    std::fs::write(beside_caller.join("cli-config.json"), allowlist).expect("caller config");
    std::fs::write(inside_repo.join("cli-config.json"), unrestricted).expect("repo config");

    let output = rune(home.path())
        .current_dir(caller.path())
        .env("CURSOR_CONFIG_DIR", "settings")
        .args([
            "--json", "run", "cursor", "Review", "--repo", "repo", "--binary", binary,
        ])
        .output()
        .expect("run output");
    assert_eq!(output.status.code(), Some(125), "{output:?}");
    let result = confirmation_of(&output);
    assert_eq!(result["kind"], "configuration_error", "{result}");
    let message = result["details"]["message"].as_str().expect("message");
    assert!(message.contains("approvalMode unrestricted"), "{message}");
    let expected = canonical(&caller.path().join("repo")) + "/settings/cli-config.json";
    assert!(message.contains(&expected), "{message}");
    assert!(!marker.exists(), "the harness started");

    // The other way round, the allowing file inside the repository counts.
    std::fs::write(beside_caller.join("cli-config.json"), unrestricted).expect("caller config");
    std::fs::write(inside_repo.join("cli-config.json"), allowlist).expect("repo config");
    rune(home.path())
        .current_dir(caller.path())
        .env("CURSOR_CONFIG_DIR", "settings")
        .args([
            "run", "cursor", "Review", "--repo", "repo", "--binary", binary,
        ])
        .assert()
        .success()
        .stdout("ran\n");
}

#[cfg(unix)]
#[test]
fn cursor_nested_or_truncated_result_never_hides_a_top_level_error() {
    let home = tempfile::tempdir().expect("home");
    let repository = tempfile::tempdir().expect("repository");
    let repo = repository.path().to_str().expect("repository path");
    let run = |binary: &std::path::Path| {
        let output = rune(home.path())
            .args([
                "--json",
                "run",
                "cursor",
                "Review",
                "--repo",
                repo,
                "--binary",
                binary.to_str().expect("provider path"),
            ])
            .output()
            .expect("run output");
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        let result = confirmation_of(&output);
        assert_eq!(result["kind"], "surface_error", "{result}");
        assert!(result.get("text").is_none(), "{result}");
        result["details"]["message"]
            .as_str()
            .expect("message")
            .to_string()
    };

    // A pretty-printed error with a nested success on its own line.
    let nested = recording_cursor(
        home.path(),
        concat!(
            "{\n",
            "  \"type\": \"result\",\n",
            "  \"subtype\": \"error\",\n",
            "  \"is_error\": true,\n",
            "  \"result\": \"Model not available\",\n",
            "  \"events\": [\n",
            "    {\"type\": \"result\", \"is_error\": false, \"result\": \"stale success\"}\n",
            "  ]\n",
            "}",
        ),
    );
    let message = run(&nested);
    assert!(message.contains("Model not available"), "{message}");

    // A stale success, then an error the stream cut short.
    let truncated = recording_cursor(
        home.path(),
        concat!(
            "{\"type\":\"result\",\"result\":\"stale success\"}\n",
            "{\"type\":\"result\",\"is_error\":true,\"result\":\"Model not avail",
        ),
    );
    let message = run(&truncated);
    assert!(message.contains("not JSON"), "{message}");
}
