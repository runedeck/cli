//! `rune vm` against a stand-in `limactl` that keeps its instances in a
//! scratch folder and logs every call. No test starts a VM or reaches the
//! network: the hub is a stand-in on loopback.
#![cfg(unix)]

mod support;

use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};

use serde_json::Value;

/// The stand-in `limactl`. `$FAKE_LIMA/instances/<name>/` holds an
/// instance's `lima.yaml` and `status`, `$FAKE_LIMA/guest` the guest
/// user's home, and `$FAKE_LIMA/calls.log` one line per call.
const LIMACTL: &str = r#"#!/bin/bash
root="$FAKE_LIMA"
inst="$root/instances"
home="$root/guest"
printf '%s\n' "$*" >> "$root/calls.log"
case "$1" in
    --version) echo "limactl version 2.3.0" ;;
    list)
        for dir in "$inst"/*/; do
            [ -d "$dir" ] || continue
            printf '{"name":"%s","status":"%s","dir":"%s"}\n' "$(basename "$dir")" "$(cat "$dir/status")" "${dir%/}"
        done ;;
    create)
        mkdir -p "$inst/$4"
        cat > "$inst/$4/lima.yaml"
        echo Stopped > "$inst/$4/status" ;;
    start)
        name="${!#}"; foreground=""
        for arg in "$@"; do [ "$arg" = --foreground ] && foreground=1; done
        [ -e "$root/fail-start" ] && { echo "a boot script failed" >&2; exit 1; }
        echo Running > "$inst/$name/status"
        if [ -n "$foreground" ]; then
            while [ "$(cat "$inst/$name/status")" = Running ]; do sleep 0.1; done
        fi ;;
    stop) echo Stopped > "$inst/${!#}/status" ;;
    shell)
        script="$7"
        case "$script" in
            *keys.XXXXXX*)
                mkdir -p "$home/.config/agent/keys"
                while read -r role key; do printf '%s' "$key" > "$home/.config/agent/keys/$role.key"; done
                echo wrote ;;
            *guard.ok*) [ -e "$root/not-ready" ] && exit 1; exit 0 ;;
            'printf %s "$HOME"') printf %s "$home" ;;
            *'t3 pair'*) printf '%s\n' "QR-CODE-BLOCKS" "http://192.168.5.15:43773/pair#token=PAIRING-CODE-FOR-TESTS" ;;
            *v1/models*)
                while read -r role url model; do
                    if [ -s "$home/.config/agent/keys/$role.key" ]; then echo "$role=listed"; else echo "$role=refused"; fi
                done ;;
            *'file='*)
                file="$(printf '%s\n' "$script" | sed -n "s/^file='\(.*\)'$/\1/p")"
                mkdir -p "$(dirname "$file")"
                cat > "$file"
                echo wrote ;;
            cat*)
                file="$(printf '%s\n' "$script" | sed -n "s/^cat '\([^']*\)'.*/\1/p")"
                cat "$file" 2>/dev/null || true ;;
            *) echo "unknown script" >&2; exit 2 ;;
        esac ;;
    *) echo "unknown command $1" >&2; exit 2 ;;
esac
"#;

/// The stand-in `secretspec`: it logs the name it reads and prints a value
/// made from it, so a test can look for the value in every output.
const SECRETSPEC: &str = r#"#!/bin/bash
printf '%s\n' "$2" >> "$FAKE_LIMA/secretspec.log"
printf 'value-of-%s' "$2"
"#;

struct Scene {
    _root: tempfile::TempDir,
    root: PathBuf,
    home: PathBuf,
    /// The port of a stand-in for the VM tool's forward on loopback, which
    /// answers every request with 200.
    forward: u16,
}

/// A stand-in for the host's forward of the guest's T3 Code server.
fn forward() -> u16 {
    use std::io::{Read as _, Write as _};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("address").port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut buffer = [0_u8; 1024];
            let _ = stream.read(&mut buffer);
            let _ = stream.write_all(b"HTTP/1.0 200 OK\r\nContent-Length: 0\r\n\r\n");
        }
    });
    port
}

impl Scene {
    fn new() -> Self {
        Self::with_hub("http://127.0.0.1:9")
    }

    fn with_hub(hub: &str) -> Self {
        let root = tempfile::tempdir().expect("scratch");
        let path = root.path().to_path_buf();
        let home = path.join("home");
        for dir in [
            "bin",
            "lima/instances",
            "lima/guest",
            "state",
            "lima-home",
            "home/.config/rune",
        ] {
            std::fs::create_dir_all(path.join(dir)).expect("scene folder");
        }
        executable(&path.join("bin/limactl"), LIMACTL);
        executable(&path.join("bin/secretspec"), SECRETSPEC);
        std::fs::write(
            home.join(".config/rune/secretspec.toml"),
            "[project]\nname = \"vm\"\n",
        )
        .expect("manifest");
        std::fs::write(
            home.join(".config/rune/config.yaml"),
            format!(
                "secrets: {manifest}\nvm:\n  profiles:\n    claude: hub\n    codex: hub\nlaunch:\n  profiles:\n    claude:\n      hub:\n        model: hub-claude\n        env:\n          ANTHROPIC_BASE_URL: {hub}\n          ANTHROPIC_AUTH_TOKEN:\n            from_env: HUB_KEY\n    codex:\n      hub:\n        model: hub-codex\n        env:\n          OPENAI_BASE_URL: {hub}/v1\n          OPENAI_API_KEY:\n            from_env: HUB_KEY_CODEX\n",
                manifest = home.join(".config/rune/secretspec.toml").display()
            ),
        )
        .expect("rune configuration");
        Self {
            _root: root,
            root: path,
            home,
            forward: forward(),
        }
    }

    /// Run rune. An `up` gets the stand-in forward's port, which only a
    /// create uses.
    fn rune(&self, args: &[&str]) -> std::process::Output {
        let mut command = support::rune_process();
        self.environment(&mut command);
        command.args(args).stdin(std::process::Stdio::null());
        if args.starts_with(&["vm", "up"]) && !args.contains(&"--port") {
            command.args(["--port", &self.forward.to_string()]);
        }
        command.output().expect("run rune")
    }

    fn environment(&self, command: &mut std::process::Command) {
        let path = format!(
            "{}:{}",
            self.root.join("bin").display(),
            std::env::var("PATH").unwrap_or_default()
        );
        command
            .env("HOME", &self.home)
            .env("PATH", path)
            .env("FAKE_LIMA", self.root.join("lima"))
            .env("RUNE_LIMACTL", self.root.join("bin/limactl"))
            .env("RUNE_STATE_DIR", self.root.join("state"))
            .env("LIMA_HOME", self.root.join("lima-home"))
            .env_remove("RUNE_SECRETS")
            .env_remove("RUNE_SECRETS_PROFILE")
            .env_remove("HUB_KEY")
            .env_remove("HUB_KEY_CODEX");
    }

    fn calls(&self) -> String {
        std::fs::read_to_string(self.root.join("lima/calls.log")).unwrap_or_default()
    }

    fn instance(&self, name: &str) -> PathBuf {
        self.root.join("lima/instances").join(name)
    }

    fn status(&self, name: &str) -> String {
        std::fs::read_to_string(self.instance(name).join("status"))
            .unwrap_or_default()
            .trim()
            .to_string()
    }

    fn set_status(&self, name: &str, status: &str) {
        std::fs::write(self.instance(name).join("status"), format!("{status}\n")).expect("status");
    }

    fn touch(&self, file: &str) {
        std::fs::write(self.root.join("lima").join(file), "").expect("flag");
    }

    fn state_files(&self, suffix: &str) -> Vec<PathBuf> {
        std::fs::read_dir(self.root.join("state/vm")).map_or_else(
            |_| Vec::new(),
            |entries| {
                entries
                    .filter_map(Result::ok)
                    .map(|entry| entry.path())
                    .filter(|path| path.extension().is_some_and(|ext| ext == suffix))
                    .collect()
            },
        )
    }
}

fn executable(path: &Path, content: &str) {
    std::fs::write(path, content).expect("stand-in");
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).expect("mode");
}

fn json(output: &std::process::Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "stdout is not JSON ({error}): {}\nstderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

fn stage<'a>(report: &'a Value, name: &str) -> &'a Value {
    report["stages"]
        .as_array()
        .and_then(|stages| stages.iter().find(|stage| stage["stage"] == name))
        .unwrap_or_else(|| panic!("no stage {name} in {report}"))
}

fn count(text: &str, prefix: &str) -> usize {
    text.lines().filter(|line| line.starts_with(prefix)).count()
}

#[test]
fn up_creates_prepares_and_a_second_run_changes_nothing() {
    let scene = Scene::new();
    let first = scene.rune(&["vm", "up", "agent-linux", "--json"]);
    assert!(first.status.success(), "{first:?}");
    let report = json(&first);
    assert_eq!(stage(&report, "created")["state"], "wrote");
    assert_eq!(stage(&report, "prepared")["state"], "wrote");
    assert_eq!(stage(&report, "ready")["state"], "ok");
    assert_eq!(stage(&report, "keys")["state"], "pending");
    let config = std::fs::read(scene.instance("agent-linux").join("lima.yaml")).expect("lima.yaml");
    let parsed: serde_yaml::Value = serde_yaml::from_slice(&config).expect("YAML");
    assert_eq!(parsed["mounts"], serde_yaml::Value::Sequence(Vec::new()));
    assert_eq!(parsed["param"]["runeHub"], "127.0.0.1:9");
    let prepared = scene.state_files("prepared");
    assert_eq!(prepared.len(), 1);
    let digest = std::fs::read(&prepared[0]).expect("prepared");

    let second = scene.rune(&["vm", "up", "agent-linux", "--json"]);
    assert!(second.status.success(), "{second:?}");
    let report = json(&second);
    for name in ["created", "prepared", "ready"] {
        assert_eq!(stage(&report, name)["state"], "ok", "{report}");
    }
    let calls = scene.calls();
    assert_eq!(count(&calls, "create "), 1, "{calls}");
    assert_eq!(count(&calls, "start "), 1, "{calls}");
    assert_eq!(
        std::fs::read(scene.instance("agent-linux").join("lima.yaml")).unwrap(),
        config
    );
    assert_eq!(std::fs::read(&prepared[0]).unwrap(), digest);
}

#[test]
fn an_unattended_run_reads_no_secret() {
    let scene = Scene::new();
    let output = scene.rune(&["vm", "up", "agent-linux", "--json"]);
    assert!(output.status.success(), "{output:?}");
    let keys = stage(&json(&output), "keys").clone();
    assert_eq!(keys["state"], "pending");
    let detail = keys["detail"].as_str().unwrap_or_default();
    assert!(
        detail.contains("HUB_KEY_VM_") && detail.contains("HUB_KEY_CODEX_VM_"),
        "{detail}"
    );
    assert!(!scene.root.join("lima/secretspec.log").exists());
}

#[test]
fn a_host_wide_override_stops_the_start() {
    let scene = Scene::new();
    assert!(scene.rune(&["vm", "up", "agent-linux"]).status.success());
    assert!(scene.rune(&["vm", "stop", "agent-linux"]).status.success());
    std::fs::create_dir_all(scene.root.join("lima-home/_config")).unwrap();
    std::fs::write(
        scene.root.join("lima-home/_config/override.yaml"),
        "mounts:\n- location: \"~\"\n  writable: true\n",
    )
    .unwrap();
    let starts = count(&scene.calls(), "start ");
    let output = scene.rune(&["vm", "up", "agent-linux", "--json"]);
    assert!(!output.status.success(), "{output:?}");
    let error = String::from_utf8_lossy(&output.stdout).to_string()
        + &String::from_utf8_lossy(&output.stderr);
    assert!(
        error.contains("override.yaml") && error.contains("mounts"),
        "{error}"
    );
    assert_eq!(count(&scene.calls(), "start "), starts);
    assert_eq!(scene.status("agent-linux"), "Stopped");
}

#[test]
fn a_changed_instance_stays_stopped() {
    let scene = Scene::new();
    assert!(scene.rune(&["vm", "up", "agent-linux"]).status.success());
    assert!(scene.rune(&["vm", "stop", "agent-linux"]).status.success());
    let path = scene.instance("agent-linux").join("lima.yaml");
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(
        &path,
        text.replace("hostLoopback: false", "hostLoopback: true"),
    )
    .unwrap();
    let starts = count(&scene.calls(), "start ");
    let output = scene.rune(&["vm", "up", "agent-linux"]);
    assert!(!output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("networkOpts"),
        "{output:?}"
    );
    assert_eq!(count(&scene.calls(), "start "), starts);
}

#[test]
fn a_failed_readiness_stops_and_holds_and_the_job_keeps_it_down() {
    let scene = Scene::new();
    scene.touch("not-ready");
    let output = scene.rune(&["vm", "up", "agent-linux"]);
    assert!(!output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("held"),
        "{output:?}"
    );
    assert_eq!(scene.status("agent-linux"), "Stopped");
    assert!(count(&scene.calls(), "stop ") >= 1);
    let held = scene.state_files("held");
    assert_eq!(held.len(), 1);
    assert!(
        std::fs::read_to_string(&held[0])
            .unwrap()
            .contains("readiness")
    );
    assert_eq!(scene.state_files("prepared"), Vec::<PathBuf>::new());

    let starts = count(&scene.calls(), "start ");
    let job = scene.rune(&["vm", "up", "agent-linux", "--supervised"]);
    assert_eq!(job.status.code(), Some(0), "{job:?}");
    assert_eq!(count(&scene.calls(), "start "), starts);
}

#[test]
fn stop_holds_and_the_job_does_not_start() {
    let scene = Scene::new();
    assert!(scene.rune(&["vm", "up", "agent-linux"]).status.success());
    let stop = scene.rune(&["vm", "stop", "agent-linux", "--json"]);
    assert!(stop.status.success(), "{stop:?}");
    assert_eq!(scene.status("agent-linux"), "Stopped");
    assert_eq!(scene.state_files("held").len(), 1);
    let starts = count(&scene.calls(), "start ");
    let job = scene.rune(&["vm", "up", "agent-linux", "--supervised", "--json"]);
    assert_eq!(job.status.code(), Some(0), "{job:?}");
    assert_eq!(stage(&json(&job), "start")["state"], "held");
    assert_eq!(count(&scene.calls(), "start "), starts);

    // A hold comes before every other check: a forbidden override on the
    // host still ends the job with success, so it does not restart.
    std::fs::create_dir_all(scene.root.join("lima-home/_config")).unwrap();
    std::fs::write(
        scene.root.join("lima-home/_config/override.yaml"),
        "cpus: 2\n",
    )
    .unwrap();
    let job = scene.rune(&["vm", "up", "agent-linux", "--supervised"]);
    assert_eq!(job.status.code(), Some(0), "{job:?}");
    assert_eq!(count(&scene.calls(), "start "), starts);
}

#[test]
fn the_job_starts_a_prepared_vm_and_exits_on_a_stop() {
    let scene = Scene::new();
    assert!(scene.rune(&["vm", "up", "agent-linux"]).status.success());
    assert!(scene.rune(&["vm", "stop", "agent-linux"]).status.success());
    assert!(scene.rune(&["vm", "up", "agent-linux"]).status.success());
    scene.set_status("agent-linux", "Stopped");
    let mut command = support::rune_process();
    scene.environment(&mut command);
    let mut job = command
        .args(["vm", "up", "agent-linux", "--supervised"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("job");
    let started = std::time::Instant::now();
    while scene.status("agent-linux") != "Running" {
        assert!(
            started.elapsed() < std::time::Duration::from_secs(20),
            "the job did not start the VM"
        );
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert_eq!(
        count(&scene.calls(), "start --tty=false --foreground agent-linux"),
        1
    );
    assert!(scene.rune(&["vm", "stop", "agent-linux"]).status.success());
    let status = job.wait().expect("job exit");
    assert_eq!(status.code(), Some(0));
}

#[test]
fn an_instance_rune_did_not_create_is_left_alone() {
    let scene = Scene::new();
    std::fs::create_dir_all(scene.instance("default")).unwrap();
    std::fs::write(scene.instance("default").join("lima.yaml"), "mounts: []\n").unwrap();
    scene.set_status("default", "Stopped");
    let output = scene.rune(&["vm", "up", "default"]);
    assert!(!output.status.success(), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("no rune VM id"),
        "{output:?}"
    );
    assert_eq!(count(&scene.calls(), "start "), 0);
    let listed = scene.rune(&["vm", "--json"]);
    assert_eq!(json(&listed), serde_json::json!([]));
}

#[test]
fn an_unreadable_state_changes_nothing() {
    let scene = Scene::new();
    assert!(scene.rune(&["vm", "up", "agent-linux"]).status.success());
    scene.set_status("agent-linux", "Broken");
    let before = scene.calls();
    for args in [["vm", "up", "agent-linux"], ["vm", "stop", "agent-linux"]] {
        let output = scene.rune(&args);
        assert!(!output.status.success(), "{output:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("unknown"),
            "{output:?}"
        );
    }
    let after = scene.calls();
    let new: Vec<&str> = after.lines().skip(before.lines().count()).collect();
    assert!(
        new.iter()
            .all(|line| line.starts_with("list") || line.starts_with("--version")),
        "{new:?}"
    );
}

#[test]
fn list_names_the_vm_with_its_id() {
    let scene = Scene::new();
    assert!(scene.rune(&["vm", "up", "agent-linux"]).status.success());
    let listed = json(&scene.rune(&["vm", "--json"]));
    assert_eq!(listed[0]["name"], "agent-linux");
    assert_eq!(listed[0]["status"], "Running");
    assert_eq!(listed[0]["port"], scene.forward);
    assert_eq!(listed[0]["id"].as_str().map(str::len), Some(8));
}

#[test]
fn a_missing_tool_names_the_install() {
    let scene = Scene::new();
    let mut command = support::rune_process();
    scene.environment(&mut command);
    let output = command
        .args(["vm", "up", "agent-linux"])
        .env("RUNE_LIMACTL", scene.root.join("bin/no-such-limactl"))
        .output()
        .expect("run rune");
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("install Lima"),
        "{output:?}"
    );
}

/// A stand-in hub that lists two models to any bearer, for `count` requests.
/// Only the terminal test uses it, and that test needs macOS's `script`.
#[cfg(target_os = "macos")]
fn hub(count: usize) -> (String, std::thread::JoinHandle<Vec<String>>) {
    use std::io::{Read as _, Write as _};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let address = listener.local_addr().expect("address");
    let handle = std::thread::spawn(move || {
        let mut heads = Vec::new();
        for _ in 0..count {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut buffer = [0_u8; 4096];
            let read = stream.read(&mut buffer).unwrap_or(0);
            heads.push(String::from_utf8_lossy(&buffer[..read]).into_owned());
            let body = r#"{"data":[{"id":"hub-claude"},{"id":"hub-codex"}]}"#;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(response.as_bytes()).expect("write");
        }
        heads
    });
    (format!("http://{address}"), handle)
}

/// The owner's run in a terminal: `script` gives rune a pseudo-terminal.
#[cfg(target_os = "macos")]
#[test]
fn the_owner_places_the_keys_in_a_terminal_and_no_key_reaches_output() {
    let (url, handle) = hub(2);
    let scene = Scene::with_hub(&url);
    let mut command = std::process::Command::new("script");
    support::isolate_process(&mut command);
    scene.environment(&mut command);
    let output = command
        .args(["-q", "/dev/null"])
        .arg(support::binary())
        .args([
            "vm",
            "up",
            "agent-linux",
            "--port",
            &scene.forward.to_string(),
        ])
        .stdin(std::process::Stdio::null())
        .output()
        .expect("run rune under script");
    let text = String::from_utf8_lossy(&output.stdout).to_string()
        + &String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{text}");
    let heads = handle.join().expect("hub");
    let read =
        std::fs::read_to_string(scene.root.join("lima/secretspec.log")).expect("secretspec log");
    let names: Vec<&str> = read.lines().collect();
    assert_eq!(names.len(), 2, "{read}");
    assert!(
        names[0].starts_with("HUB_KEY_VM_") && names[1].starts_with("HUB_KEY_CODEX_VM_"),
        "{read}"
    );
    for name in &names {
        let value = format!("value-of-{name}");
        assert!(!text.contains(&value), "a key reached the output");
        assert!(
            !scene.calls().contains(&value),
            "a key reached an argument list"
        );
        assert!(
            heads.iter().any(|head| head.contains(&value)),
            "the hub never saw {name}"
        );
    }
    let guest = scene.root.join("lima/guest");
    assert_eq!(
        std::fs::read_to_string(guest.join(".config/agent/keys/claude.key")).unwrap(),
        format!("value-of-{}", names[0])
    );
    let settings = std::fs::read_to_string(guest.join(".claude/settings.json")).unwrap();
    assert!(settings.contains(".config/agent/keys/claude.key") && !settings.contains("value-of-"));
    let codex = std::fs::read_to_string(guest.join(".codex/config.toml")).unwrap();
    assert!(codex.contains(".config/agent/keys/codex.key") && !codex.contains("value-of-"));
    let link = format!(
        "http://127.0.0.1:{}/pair#token=PAIRING-CODE-FOR-TESTS",
        scene.forward
    );
    assert!(text.contains(&link), "{text}");
    assert!(!text.contains("192.168.5.15"), "{text}");
}
