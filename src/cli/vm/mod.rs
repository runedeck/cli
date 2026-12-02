//! `rune vm`: agent VMs, Linux guests in which a coding agent runs without
//! approval checks. One owner command, `up`, creates, prepares, checks and
//! connects a VM in stages and resumes at the first stage that is not done.
//! Every start compares the VM tool's configuration of the instance with
//! the template that rune embeds. Lima is the first VM tool; the word
//! "provider" already has two meanings in rune, so this module says VM
//! tool.

mod keys;
mod lima;
mod state;
mod template;

#[cfg(test)]
mod tests;

use std::fmt::Write as _;
use std::io::IsTerminal as _;
use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs, UdpSocket};
use std::time::{Duration, Instant};

use rune::error::{Error, ErrorKind};
use rune::ontology::{self, ResolvedConfig};
use serde_json::json;
use serde_yaml::Value;

/// How long a start waits for readiness: the first boot installs programs.
const READY_WAIT: Duration = Duration::from_mins(20);
/// How long a stop waits for the VM tool to report "Stopped".
const STOP_WAIT: Duration = Duration::from_mins(2);
const POLL: Duration = Duration::from_secs(2);

/// The `rune vm` subcommands.
#[derive(clap::Subcommand)]
pub(crate) enum VmAction {
    /// List the VMs that carry rune's id
    List,
    /// Create, prepare, check and connect a VM, resuming at the first stage that is not done
    Up {
        /// The VM's name: lower case letters, digits and hyphens.
        name: String,
        /// The host port of the guest's T3 Code server, at create. Defaults to 43773.
        #[arg(long)]
        port: Option<u16>,
        /// Print a new T3 Code pairing code.
        #[arg(long)]
        pair: bool,
        /// The supervisor job's start: refuses a held or unprepared VM, then waits while it runs.
        #[arg(long)]
        supervised: bool,
    },
    /// Check every stage of a VM. Changes nothing
    Doctor {
        /// The VM's name.
        name: String,
    },
    /// Hold a VM stopped, so its job does not start it, and stop it
    Stop {
        /// The VM's name.
        name: String,
    },
}

pub(crate) fn execute(action: Option<VmAction>, json: bool) -> Result<i32, Error> {
    match action.unwrap_or(VmAction::List) {
        VmAction::List => list(json),
        VmAction::Up {
            name,
            port,
            pair,
            supervised,
        } => {
            valid_name(&name)?;
            if supervised {
                supervise(&name, json)
            } else {
                up(&name, port, pair, json)
            }
        }
        VmAction::Doctor { name } => {
            valid_name(&name)?;
            doctor(&name, json)
        }
        VmAction::Stop { name } => {
            valid_name(&name)?;
            stop(&name, json)
        }
    }
}

fn valid_name(name: &str) -> Result<(), Error> {
    let mut chars = name.chars();
    let first = chars.next().is_some_and(|c| c.is_ascii_lowercase());
    if first
        && name.len() <= 30
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    {
        return Ok(());
    }
    Err(Error::new(
        ErrorKind::Config,
        format!("not a VM name: {name}. Use up to 30 lower case letters, digits and hyphens"),
    )
    .with_code("vm.name"))
}

fn fail(code: &'static str, message: impl Into<String>) -> Error {
    Error::new(ErrorKind::Deploy, message.into()).with_code(code)
}

fn io(message: String) -> Error {
    Error::new(ErrorKind::Io, message).with_code("vm.tool")
}

/// The VM tool must be installed and new enough. rune installs nothing.
fn require_tool() -> Result<(), Error> {
    match lima::version() {
        Some(version) if version >= lima::MINIMUM => Ok(()),
        Some((major, minor, patch)) => Err(fail(
            "vm.tool_old",
            format!(
                "limactl {major}.{minor}.{patch} is older than 2.3.0, which has the settings of the template: upgrade Lima"
            ),
        )),
        None => Err(fail(
            "vm.tool_missing",
            "limactl is not installed: install Lima (on macOS: brew install lima)",
        )),
    }
}

/// The instance of `name`, `None` when the VM tool has none. A list that
/// the tool cannot give, or a state other than Running or Stopped, is an
/// error that changes nothing.
fn find(name: &str) -> Result<Option<lima::Instance>, Error> {
    let unknown = |reason: String| {
        fail(
            "vm.state_unknown",
            format!(
                "the state of the VM {name} is unknown: {reason}. Inside a harness's command sandbox Lima cannot read its instances, so run the command from your own terminal. Nothing was changed"
            ),
        )
    };
    let instance = lima::list()
        .map_err(unknown)?
        .into_iter()
        .find(|instance| instance.name == name);
    if let Some(instance) = &instance
        && !matches!(instance.status.as_str(), "Running" | "Stopped")
    {
        return Err(unknown(format!("Lima reports it as {}", instance.status)));
    }
    Ok(instance)
}

/// The id that rune gave the instance at create.
fn vm_id(name: &str, config: &Value) -> Result<String, Error> {
    config
        .get("param")
        .and_then(|params| params.get("runeVmId"))
        .and_then(Value::as_str)
        .filter(|id| id.len() == 8 && id.chars().all(|c| c.is_ascii_hexdigit()))
        .map(str::to_string)
        .ok_or_else(|| {
            fail(
                "vm.foreign",
                format!("the instance {name} carries no rune VM id: rune did not create it and changes nothing on it"),
            )
        })
}

/// The checks every start passes: no host-wide file of the VM tool that
/// sets a key, the whole configuration equal to the template rendered with
/// the instance's own values, and equal to what rune created and what
/// readiness passed with.
fn preflight(name: &str, id: &str, config: &Value) -> Result<String, Error> {
    if let Some(home) = lima::home() {
        for file in lima::host_wide_files(&home) {
            let text = match std::fs::read_to_string(&file) {
                Ok(text) => text,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => {
                    return Err(fail(
                        "vm.override",
                        format!("cannot read {}: {error}", file.display()),
                    ));
                }
            };
            let value: Value = serde_yaml::from_str(&text).map_err(|_| {
                fail(
                    "vm.override",
                    format!(
                        "{} is not YAML, so the VM {name} does not start",
                        file.display()
                    ),
                )
            })?;
            let keys = template::overridden(&value);
            if !keys.is_empty() {
                return Err(fail(
                    "vm.override",
                    format!(
                        "{} sets {} for every instance, so the VM {name} does not start",
                        file.display(),
                        keys.join(", ")
                    ),
                ));
            }
        }
    }
    let differences = template::differences(config).map_err(|reason| fail("vm.config", reason))?;
    if !differences.is_empty() {
        return Err(fail(
            "vm.config",
            format!(
                "the VM {name} differs from rune's template in {}: it stays stopped and keeps its disk. A new VM gets the current template",
                differences.join(", ")
            ),
        ));
    }
    let digest = template::digest(config);
    for (what, recorded) in [
        ("created", state::created(id)?),
        ("prepared", state::prepared(id)?),
    ] {
        if recorded.is_some_and(|recorded| recorded != digest) {
            return Err(fail(
                "vm.config",
                format!(
                    "the configuration of the VM {name} changed since rune {what} it: it stays stopped"
                ),
            ));
        }
    }
    Ok(digest)
}

/// One line of a report: a stage or a check, its state, and what it says.
#[derive(Debug, Clone, serde::Serialize)]
struct Line {
    stage: &'static str,
    state: &'static str,
    detail: String,
}

struct Report {
    name: String,
    lines: Vec<Line>,
    pairing: Option<String>,
}

impl Report {
    fn new(name: &str) -> Self {
        Self {
            name: name.to_string(),
            lines: Vec::new(),
            pairing: None,
        }
    }

    fn add(&mut self, stage: &'static str, outcome: &'static str, detail: impl Into<String>) {
        self.lines.push(Line {
            stage,
            state: outcome,
            detail: detail.into(),
        });
    }

    fn failed(&self) -> bool {
        self.lines.iter().any(|line| line.state == "fail")
    }

    fn print(&self, json: bool) {
        if json {
            println!(
                "{}",
                json!({"vm": self.name, "stages": self.lines, "pairing": self.pairing})
            );
            return;
        }
        let mut out = String::new();
        for line in &self.lines {
            let _ = writeln!(out, "{:<9} {:<8} {}", line.stage, line.state, line.detail);
        }
        if let Some(pairing) = &self.pairing {
            let _ = writeln!(
                out,
                "Enter this pairing code in the host's T3 Code:\n{pairing}"
            );
        }
        print!("{out}");
    }
}

fn list(json: bool) -> Result<i32, Error> {
    require_tool()?;
    let mut rows = Vec::new();
    for instance in lima::list().map_err(io)? {
        let Ok(config) = lima::config(&instance) else {
            continue;
        };
        let Ok(id) = vm_id(&instance.name, &config) else {
            continue;
        };
        let values = template::values_of(&config);
        rows.push(json!({
            "name": instance.name,
            "tool": "lima",
            "status": if instance.status == "Broken" { "unknown" } else { instance.status.as_str() },
            "id": id,
            "label": values.as_ref().and_then(|values| values.params.get("runeLabel").cloned()),
            "port": values.map(|values| values.port),
        }));
    }
    if json {
        println!("{}", serde_json::Value::Array(rows));
    } else if rows.is_empty() {
        println!("no VM with rune's id");
    } else {
        for row in rows {
            println!(
                "{}  {}  {}  vm-{}  127.0.0.1:{}",
                row["name"].as_str().unwrap_or_default(),
                row["tool"].as_str().unwrap_or_default(),
                row["status"].as_str().unwrap_or_default(),
                row["id"].as_str().unwrap_or_default(),
                row["port"]
            );
        }
    }
    Ok(0)
}

/// The owner's command: every stage, resuming at the first that is not done.
fn up(name: &str, port: Option<u16>, pair: bool, json: bool) -> Result<i32, Error> {
    require_tool()?;
    let config = ontology::load()?;
    let _lock = state::lock(name)?;
    let mut report = Report::new(name);
    let instance = if let Some(instance) = find(name)? {
        report.add("created", "ok", format!("Lima instance {name}"));
        instance
    } else {
        create(name, port, &config)?;
        report.add(
            "created",
            "wrote",
            format!("Lima instance {name} from rune's template"),
        );
        find(name)?
            .ok_or_else(|| fail("vm.create", format!("limactl created no instance {name}")))?
    };
    let lima_config = lima::config(&instance).map_err(io)?;
    let id = vm_id(name, &lima_config)?;
    let digest = preflight(name, &id, &lima_config)?;
    let port = port_of(&lima_config);
    state::release(&id)?;
    if instance.status != "Running"
        && let Err(reason) = lima::start(name)
    {
        return Err(failed_start(name, &id, &reason).0);
    }
    if !ready(name, port) {
        return Err(failed_start(name, &id, "the readiness check failed").0);
    }
    if state::prepared(&id)?.is_none() {
        state::set_prepared(&id, &digest)?;
        report.add("prepared", "wrote", "the first boot finished the guest");
    } else {
        report.add("prepared", "ok", "the guest was prepared before");
    }
    report.add(
        "ready",
        "ok",
        format!("T3 Code answers through 127.0.0.1:{port}"),
    );
    let keys_ready = keys_stage(&mut report, &config, name, &id)?;
    if keys_ready && (pair || !state::paired(&id)?) {
        report.pairing = Some(pairing_code(name, port)?);
        state::set_paired(&id)?;
        report.add(
            "link",
            "ok",
            "pairing code printed below, valid five minutes",
        );
    } else if keys_ready {
        report.add(
            "link",
            "ok",
            format!("a code was printed before; a new one: rune vm up {name} --pair"),
        );
    } else {
        report.add("link", "pending", "the pairing code follows the keys");
    }
    report.print(json);
    Ok(i32::from(report.failed()))
}

/// The key stage. `true` when the keys are in place at its end.
fn keys_stage(
    report: &mut Report,
    config: &ResolvedConfig,
    name: &str,
    id: &str,
) -> Result<bool, Error> {
    let routes = match keys::routes(config) {
        Ok(routes) => routes,
        Err(error) => {
            report.add("keys", "pending", error.to_string());
            return Ok(false);
        }
    };
    if keys::guest_answers(name, &routes)? && keys::settings_in_place(name, &routes)? {
        report.add(
            "keys",
            "ok",
            "the hub lists each profile's model to its key file in the guest",
        );
        return Ok(true);
    }
    let names: Vec<String> = routes.iter().map(|route| route.vm_key(id)).collect();
    if !std::io::stdin().is_terminal() {
        report.add(
            "keys",
            "pending",
            format!(
                "make the hub client agent@vm-{id}, place its keys as {} in this account's store, then run `rune vm up {name}` in your terminal",
                names.join(" and ")
            ),
        );
        return Ok(false);
    }
    let values = keys::read(config, &routes, id)?;
    keys::check(&routes, &values)?;
    let wrote = keys::place(name, &values)?;
    drop(values);
    let changed = keys::settings(name, &routes)?;
    if !keys::guest_answers(name, &routes)? {
        return Err(fail(
            "vm.key_guest",
            format!(
                "keys: the hub does not list each profile's model to the key files inside the VM {name}"
            ),
        ));
    }
    report.add(
        "keys",
        if wrote || changed { "wrote" } else { "ok" },
        format!(
            "{} placed; the hub lists each profile's model from the guest",
            names.join(" and ")
        ),
    );
    Ok(true)
}

/// A fresh pairing link from the guest's T3 Code. T3 Code names the
/// guest's own address, which the host cannot reach, so the link gets the
/// host's forward on loopback instead. Only such links leave the guest:
/// every other line of its output stays behind, so a guest program cannot
/// put other text into rune's report.
fn pairing_code(name: &str, port: u16) -> Result<String, Error> {
    let output = lima::exec(
        name,
        "export PATH=\"$HOME/.local/bin:$PATH\"; t3 pair --ttl 5m --label \"$(hostname)\"",
        b"",
    )
    .map_err(io)?;
    let links = pairing_links(&String::from_utf8_lossy(&output.stdout), port);
    if !output.status.success() || links.is_empty() {
        return Err(fail(
            "vm.pair",
            format!(
                "the guest's T3 Code printed no pairing link: rune vm up {name} --pair tries again"
            ),
        ));
    }
    Ok(links.join("\n"))
}

/// The pairing links in T3 Code's output, each moved onto the host's
/// forward: `http://127.0.0.1:<port>` with the link's own path and
/// fragment. Only http or https URLs of safe characters count, at most
/// three.
pub(crate) fn pairing_links(output: &str, port: u16) -> Vec<String> {
    output
        .split_whitespace()
        .filter(|token| {
            token.len() <= 400
                && token
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || ":/?#&=._~%+-[]@".contains(c))
        })
        .filter_map(|token| url::Url::parse(token).ok())
        .filter(|url| matches!(url.scheme(), "http" | "https"))
        .map(|url| {
            let mut link = format!("http://127.0.0.1:{port}{}", url.path());
            if let Some(query) = url.query() {
                link.push('?');
                link.push_str(query);
            }
            if let Some(fragment) = url.fragment() {
                link.push('#');
                link.push_str(fragment);
            }
            link
        })
        .take(3)
        .collect()
}

fn port_of(config: &Value) -> u16 {
    template::values_of(config).map_or(template::GUEST_PORT, |values| values.port)
}

/// Readiness: the guest's own check passes, and T3 Code answers through
/// the host's forward on loopback.
fn ready(name: &str, port: u16) -> bool {
    lima::exec(name, template::READY, b"").is_ok_and(|output| output.status.success())
        && forward_answers(port)
}

/// An HTTP answer from 127.0.0.1:<port> with a 2xx or 3xx status.
fn forward_answers(port: u16) -> bool {
    use std::io::{Read as _, Write as _};
    let address = SocketAddr::from(([127, 0, 0, 1], port));
    let Ok(mut stream) = TcpStream::connect_timeout(&address, Duration::from_secs(3)) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    if stream
        .write_all(b"GET / HTTP/1.0\r\nHost: 127.0.0.1\r\n\r\n")
        .is_err()
    {
        return false;
    }
    let mut head = [0_u8; 16];
    let read = stream.read(&mut head).unwrap_or(0);
    let head = String::from_utf8_lossy(&head[..read]);
    head.starts_with("HTTP/")
        && matches!(
            head.split(' ').nth(1).and_then(|code| code.chars().next()),
            Some('2' | '3')
        )
}

/// A start that failed: stop the VM, wait until it is stopped, and record
/// the hold with its reason. The flag is `true` when every step of the
/// cleanup worked; the error names each one that did not.
fn failed_start(name: &str, id: &str, reason: &str) -> (Error, bool) {
    let mut problems = Vec::new();
    if let Err(error) = lima::stop(name) {
        problems.push(error);
    }
    if !wait_stopped(name) {
        problems.push("the VM did not report Stopped".to_string());
    }
    let note = if problems.is_empty() {
        reason.to_string()
    } else {
        format!("{reason}; {}", problems.join("; "))
    };
    if let Err(error) = state::hold(id, &note) {
        problems.push(format!("no hold recorded: {error}"));
    }
    let message = if problems.is_empty() {
        format!(
            "the VM {name} is not ready ({reason}): it is stopped and held. `rune vm up {name}` tries again"
        )
    } else {
        format!(
            "the VM {name} is not ready ({reason}), and its cleanup failed: {}. Check it with `rune vm doctor {name}`",
            problems.join("; ")
        )
    };
    (fail("vm.not_ready", message), problems.is_empty())
}

fn wait_stopped(name: &str) -> bool {
    let started = Instant::now();
    loop {
        if let Ok(Some(instance)) = lima::list().map(|all| all.into_iter().find(|i| i.name == name))
            && instance.status == "Stopped"
        {
            return true;
        }
        if started.elapsed() >= STOP_WAIT {
            return false;
        }
        std::thread::sleep(POLL);
    }
}

/// The supervisor job's start. A hold comes first: a held VM exits 0 before
/// any other check, so the job does not restart it. An unprepared VM exits
/// 0 too. Otherwise the checks of every start run, the VM starts with its
/// host agent as a child, and the job waits while the VM runs. An exit
/// without a hold is non-zero, so the job restarts through the same checks.
fn supervise(name: &str, json: bool) -> Result<i32, Error> {
    require_tool()?;
    let lock = state::lock(name)?;
    let instance =
        find(name)?.ok_or_else(|| fail("vm.missing", format!("there is no VM {name}")))?;
    let config = lima::config(&instance).map_err(io)?;
    let id = vm_id(name, &config)?;
    let mut report = Report::new(name);
    if let Some(reason) = state::held(&id)? {
        report.add("start", "held", reason);
        report.print(json);
        return Ok(0);
    }
    if state::prepared(&id)?.is_none() {
        report.add(
            "start",
            "held",
            format!("not prepared: the owner runs `rune vm up {name}` first"),
        );
        report.print(json);
        return Ok(0);
    }
    preflight(name, &id, &config)?;
    let port = port_of(&config);
    if instance.status == "Running" {
        if !ready(name, port) {
            let (error, cleaned) =
                failed_start(name, &id, "a running VM failed the readiness check");
            report.add("start", "held", error.to_string());
            report.print(json);
            return Ok(i32::from(!cleaned));
        }
        drop(lock);
        while find(name)?.is_some_and(|instance| instance.status == "Running") {
            std::thread::sleep(POLL);
        }
        return Ok(i32::from(state::held(&id)?.is_none()));
    }
    let mut child = lima::start_foreground(name).map_err(io)?;
    let started = Instant::now();
    while !ready(name, port) {
        if started.elapsed() >= READY_WAIT || child.try_wait().ok().flatten().is_some() {
            let (error, cleaned) =
                failed_start(name, &id, "the readiness check failed under the job");
            end_child(&mut child);
            report.add("start", "held", error.to_string());
            report.print(json);
            return Ok(i32::from(!cleaned));
        }
        std::thread::sleep(POLL);
    }
    drop(lock);
    report.add("start", "ok", "ready; the job waits while the VM runs");
    report.print(json);
    let _ = child.wait();
    Ok(i32::from(state::held(&id)?.is_none()))
}

/// Wait a bounded time for the VM tool's foreground child, then kill it.
fn end_child(child: &mut std::process::Child) {
    let started = Instant::now();
    while started.elapsed() < STOP_WAIT {
        if child.try_wait().ok().flatten().is_some() {
            return;
        }
        std::thread::sleep(POLL);
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn stop(name: &str, json: bool) -> Result<i32, Error> {
    require_tool()?;
    let _lock = state::lock(name)?;
    let instance =
        find(name)?.ok_or_else(|| fail("vm.missing", format!("there is no VM {name}")))?;
    let id = vm_id(name, &lima::config(&instance).map_err(io)?)?;
    state::hold(&id, "stopped by the owner")?;
    let mut report = Report::new(name);
    if instance.status == "Stopped" {
        report.add("stop", "ok", "stopped and held");
    } else {
        lima::stop(name).map_err(io)?;
        if !wait_stopped(name) {
            return Err(fail(
                "vm.stop",
                format!("the VM {name} did not report Stopped"),
            ));
        }
        report.add(
            "stop",
            "wrote",
            "stopped and held: its job does not start it",
        );
    }
    report.print(json);
    Ok(0)
}

/// Every check of every stage. Writes nothing.
fn doctor(name: &str, json: bool) -> Result<i32, Error> {
    require_tool()?;
    let mut report = Report::new(name);
    let Some(instance) = find(name)? else {
        report.add(
            "created",
            "fail",
            format!("there is no VM {name}: rune vm up {name}"),
        );
        report.print(json);
        return Ok(1);
    };
    let config = lima::config(&instance).map_err(io)?;
    let id = vm_id(name, &config)?;
    report.add("created", "ok", format!("vm-{id}, Lima instance {name}"));
    match preflight(name, &id, &config) {
        Ok(_) => report.add(
            "config",
            "ok",
            "equal to rune's template, no host-wide override",
        ),
        Err(error) => report.add("config", "fail", error.to_string()),
    }
    match state::prepared(&id)? {
        Some(_) => report.add("prepared", "ok", "readiness passed with this configuration"),
        None => report.add("prepared", "pending", format!("rune vm up {name}")),
    }
    if let Some(reason) = state::held(&id)? {
        report.add("held", "pending", reason);
    }
    if instance.status != "Running" {
        report.add(
            "ready",
            "pending",
            format!("{} : rune vm up {name}", instance.status),
        );
        report.print(json);
        return Ok(i32::from(report.failed()));
    }
    let port = port_of(&config);
    if ready(name, port) {
        report.add(
            "ready",
            "ok",
            "the guard, both guest scripts, and T3 Code through the forward",
        );
    } else {
        report.add("ready", "fail", "the readiness check fails");
    }
    forward_checks(&mut report, port);
    let loaded = ontology::load()?;
    match keys::routes(&loaded) {
        Ok(routes) => {
            let answers = keys::guest_answers(name, &routes)?;
            let settings = keys::settings_in_place(name, &routes)?;
            match (answers, settings) {
                (true, true) => report.add(
                    "keys",
                    "ok",
                    "the hub lists each profile's model to its key file",
                ),
                _ => report.add(
                    "keys",
                    "pending",
                    format!("rune vm up {name}, in your terminal"),
                ),
            }
        }
        Err(error) => report.add("keys", "pending", error.to_string()),
    }
    report.print(json);
    Ok(i32::from(report.failed()))
}

/// The forward answers on loopback, and not on the host's network address.
fn forward_checks(report: &mut Report, port: u16) {
    let loopback = SocketAddr::from(([127, 0, 0, 1], port));
    if TcpStream::connect_timeout(&loopback, Duration::from_secs(3)).is_ok() {
        report.add("forward", "ok", format!("127.0.0.1:{port} answers"));
    } else {
        report.add(
            "forward",
            "fail",
            format!("127.0.0.1:{port} does not answer"),
        );
    }
    match network_address() {
        Some(address) => {
            let target = SocketAddr::new(address, port);
            if TcpStream::connect_timeout(&target, Duration::from_secs(3)).is_ok() {
                report.add(
                    "forward",
                    "fail",
                    format!("{target} answers: the forward must listen on loopback only"),
                );
            } else {
                report.add("forward", "ok", format!("{target} does not answer"));
            }
        }
        None => report.add(
            "forward",
            "pending",
            "this machine has no network address to try",
        ),
    }
}

/// The address this machine uses for outbound traffic. Connecting a UDP
/// socket sends no packet.
fn network_address() -> Option<IpAddr> {
    let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("192.0.2.1:9").ok()?;
    let address = socket.local_addr().ok()?.ip();
    (!address.is_loopback() && !address.is_unspecified()).then_some(address)
}

/// Create the instance from the template with a new id, the pins, the
/// hub's and the receiver's addresses, and the port.
fn create(name: &str, port: Option<u16>, config: &ResolvedConfig) -> Result<(), Error> {
    let routes = keys::routes(config)?;
    let mut params = template::pins();
    let id = new_id()?;
    let hub: Vec<String> = routes
        .iter()
        .map(|route| addresses(&route.base_url))
        .collect::<Result<Vec<_>, _>>()?
        .concat();
    params.insert("runeVmId".into(), id.clone());
    params.insert("runeLabel".into(), format!("{name} on {}", host_name()));
    params.insert("runeHub".into(), dedup(hub).join(" "));
    let receiver = &config.launch.middleware.otel.endpoint;
    let receiver_addresses = addresses(receiver).unwrap_or_default();
    if receiver_addresses.is_empty() || receiver_addresses.iter().any(|item| is_loopback(item)) {
        params.insert("runeReceiver".into(), String::new());
        params.insert("runeReceiverUrl".into(), String::new());
    } else {
        params.insert("runeReceiver".into(), dedup(receiver_addresses).join(" "));
        params.insert("runeReceiverUrl".into(), receiver.clone());
    }
    let values = template::Values {
        params,
        port: port.unwrap_or(template::GUEST_PORT),
    };
    let rendered = template::render(&values).map_err(|reason| fail("vm.template", reason))?;
    lima::create(name, &rendered).map_err(io)?;
    state::set_created(&id, &template::digest(&rendered))
}

/// The `address:port` items a URL's host resolves to, IPv6 in brackets.
pub(crate) fn addresses(url: &str) -> Result<Vec<String>, Error> {
    let parsed = url::Url::parse(url).map_err(|_| {
        Error::new(ErrorKind::Config, format!("not a URL: {url}")).with_code("vm.url")
    })?;
    let host = parsed
        .host_str()
        .ok_or_else(|| {
            Error::new(ErrorKind::Config, format!("a URL without a host: {url}"))
                .with_code("vm.url")
        })?
        .trim_matches(['[', ']']);
    let port = parsed.port_or_known_default().unwrap_or(443);
    let resolved = (host, port).to_socket_addrs().map_err(|_| {
        Error::new(ErrorKind::Config, format!("{host} does not resolve")).with_code("vm.url")
    })?;
    Ok(resolved
        .map(|address| match address {
            SocketAddr::V4(v4) => format!("{}:{}", v4.ip(), v4.port()),
            SocketAddr::V6(v6) => format!("[{}]:{}", v6.ip(), v6.port()),
        })
        .collect())
}

fn is_loopback(item: &str) -> bool {
    item.starts_with("127.") || item.starts_with("[::1]")
}

fn dedup(mut items: Vec<String>) -> Vec<String> {
    items.sort();
    items.dedup();
    items
}

/// 8 random hex characters from the system's random source.
fn new_id() -> Result<String, Error> {
    use std::io::Read as _;
    let mut bytes = [0_u8; 4];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut file| file.read_exact(&mut bytes))
        .map_err(|error| io(format!("cannot read random bytes: {error}")))?;
    Ok(bytes.iter().fold(String::new(), |mut id, byte| {
        let _ = write!(id, "{byte:02x}");
        id
    }))
}

/// This machine's short name, for the label only, in the characters a
/// label allows.
fn host_name() -> String {
    std::process::Command::new("hostname")
        .arg("-s")
        .output()
        .ok()
        .map(|output| {
            String::from_utf8_lossy(&output.stdout)
                .trim()
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
                .take(60)
                .collect::<String>()
        })
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "this host".to_string())
}
