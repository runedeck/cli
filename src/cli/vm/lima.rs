//! Lima, the first VM tool: each operation of the VM tool contract as one
//! `limactl` call. A key never reaches an argument list here: data goes to
//! the guest on stdin.

use std::ffi::OsString;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};

use serde_yaml::Value;

/// The program rune runs. `RUNE_LIMACTL` names another, for the tests.
fn program() -> OsString {
    std::env::var_os("RUNE_LIMACTL").unwrap_or_else(|| OsString::from("limactl"))
}

fn command() -> Command {
    let mut command = Command::new(program());
    command.stdin(Stdio::null());
    command
}

/// The oldest Lima that has every setting the template uses.
pub(crate) const MINIMUM: (u64, u64, u64) = (2, 3, 0);

/// `limactl --version` as numbers, or `None` when `limactl` does not run.
pub(crate) fn version() -> Option<(u64, u64, u64)> {
    let output = command().arg("--version").output().ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    let version = text.split_whitespace().last()?;
    let mut parts = version
        .trim_start_matches('v')
        .split(['.', '-'])
        .map(str::parse::<u64>);
    Some((
        parts.next()?.ok()?,
        parts.next()?.ok()?,
        parts.next()?.ok()?,
    ))
}

/// One instance as `limactl list --json` names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Instance {
    pub(crate) name: String,
    /// Running, Stopped, Broken, or another word of Lima's.
    pub(crate) status: String,
    pub(crate) dir: PathBuf,
}

/// Every instance of this account. Lima prints one JSON object per line.
pub(crate) fn list() -> Result<Vec<Instance>, String> {
    let output = command()
        .args(["list", "--json"])
        .output()
        .map_err(|error| format!("cannot run limactl: {error}"))?;
    if !output.status.success() {
        return Err(format!("limactl list failed: {}", cause(&output.stderr)));
    }
    parse_list(&String::from_utf8_lossy(&output.stdout))
}

/// One instance per line. A line that does not hold a name, a status and a
/// folder makes the whole list unreadable, so no command acts on a guess.
pub(crate) fn parse_list(text: &str) -> Result<Vec<Instance>, String> {
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            let value: serde_json::Value = serde_json::from_str(line)
                .map_err(|_| "limactl list printed a line that is not JSON".to_string())?;
            let field = |key: &str| {
                value
                    .get(key)
                    .and_then(serde_json::Value::as_str)
                    .filter(|text| !text.is_empty())
                    .map(str::to_string)
                    .ok_or_else(|| format!("limactl list printed an instance without {key}"))
            };
            Ok(Instance {
                name: field("name")?,
                status: field("status")?,
                dir: PathBuf::from(field("dir")?),
            })
        })
        .collect()
}

/// The configuration that the instance was created with.
pub(crate) fn config(instance: &Instance) -> Result<Value, String> {
    let path = instance.dir.join("lima.yaml");
    let text = std::fs::read_to_string(&path)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    serde_yaml::from_str(&text).map_err(|error| format!("cannot parse {}: {error}", path.display()))
}

/// Lima's folder: `LIMA_HOME`, else `~/.lima`.
pub(crate) fn home() -> Option<PathBuf> {
    std::env::var_os("LIMA_HOME")
        .filter(|home| !home.is_empty())
        .map(PathBuf::from)
        .or_else(|| rune::folders::home_dir().map(|home| home.join(".lima")))
}

/// The host-wide files that Lima merges into every instance at each start.
pub(crate) fn host_wide_files(home: &Path) -> [PathBuf; 2] {
    [
        home.join("_config").join("default.yaml"),
        home.join("_config").join("override.yaml"),
    ]
}

/// Create the instance from a rendered template on stdin.
pub(crate) fn create(name: &str, template: &Value) -> Result<(), String> {
    let text = serde_yaml::to_string(template).map_err(|error| error.to_string())?;
    let mut child = Command::new(program())
        .args(["create", "--tty=false", "--name", name, "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("cannot run limactl: {error}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(text.as_bytes())
            .map_err(|error| format!("cannot pass the template to limactl: {error}"))?;
    }
    let output = child
        .wait_with_output()
        .map_err(|error| error.to_string())?;
    if output.status.success() {
        Ok(())
    } else {
        Err(format!("limactl create failed: {}", cause(&output.stderr)))
    }
}

/// Start the instance and wait for Lima's readiness probe. A first boot
/// downloads the image and every program, so the wait is longer than
/// Lima's own default of ten minutes.
pub(crate) fn start(name: &str) -> Result<(), String> {
    run(&["start", "--tty=false", "--timeout=20m", name], "start")
}

/// Start the instance with its host agent as a child of this process, for
/// the supervisor job: the child exits when the VM stops.
pub(crate) fn start_foreground(name: &str) -> Result<Child, String> {
    command()
        .args(["start", "--tty=false", "--foreground", name])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("cannot run limactl: {error}"))
}

pub(crate) fn stop(name: &str) -> Result<(), String> {
    run(&["stop", "--tty=false", name], "stop")
}

fn run(args: &[&str], what: &str) -> Result<(), String> {
    let output = command()
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .map_err(|error| format!("cannot run limactl: {error}"))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(format!("limactl {what} failed: {}", cause(&output.stderr)))
    }
}

/// Run a fixed script in the guest as the guest user, the script as an
/// argument and `input` on stdin, so stdin carries data only.
pub(crate) fn exec(name: &str, script: &str, input: &[u8]) -> Result<Output, String> {
    let mut child = Command::new(program())
        .args([
            "shell",
            "--workdir",
            "/",
            name,
            "bash",
            "-c",
            script,
            "rune-vm",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("cannot run limactl: {error}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        // A script that exits before it reads its input closes the pipe;
        // its exit status tells the caller what happened.
        let _ = stdin.write_all(input);
    }
    child.wait_with_output().map_err(|error| error.to_string())
}

/// The last non-empty line of a tool's error output, where limactl names the cause.
fn cause(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes)
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("no error output")
        .trim()
        .to_string()
}
