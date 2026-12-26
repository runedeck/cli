use rune::error::Error;
use rune::result::{ActionResult, DeployedFile, StudioSummary};
use std::io::{Read, Seek};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub(crate) const RULE: &str = "rules/UseMarkdownStudio.md";
const HELPER: &str = "scripts/rune_install.py";

#[derive(clap::Args, Debug, Default)]
pub(crate) struct Options {
    #[arg(
        long,
        value_name = "DIR",
        conflicts_with = "no_studio",
        help = "Use this trusted Markdown Studio package for a home install"
    )]
    pub(crate) studio_source: Option<PathBuf>,
    #[arg(
        long,
        help = "Leave Markdown Studio sessions alone during this install"
    )]
    pub(crate) no_studio: bool,
    #[arg(
        long,
        conflicts_with_all = ["source", "target", "force", "only", "interactive",
                              "strict", "model", "no_prune", "no_studio", "allow_stale"],
        help = "Set up Markdown Studio for existing home profiles without deploying a deck"
    )]
    pub(crate) studio_only: bool,
}

impl Options {
    pub(super) fn retry(&self, command: &mut String) {
        if self.no_studio {
            command.push_str(" --no-studio");
        } else if let Some(dir) = &self.studio_source {
            command.push_str(" --studio-source ");
            command.push_str(&crate::cli::shell_quote(
                &crate::cli::resolved_path(dir).to_string_lossy(),
            ));
        }
    }
}

pub(crate) struct Plan {
    home: PathBuf,
    package: Option<PathBuf>,
    scope: Vec<String>,
    preview: Option<StudioSummary>,
}

fn error(message: impl Into<String>) -> Error {
    Error::config(message).with_code("install.studio")
}

fn package(home: &Path, explicit: Option<&Path>) -> Result<Option<PathBuf>, Error> {
    if let Some(dir) = explicit {
        let dir = crate::cli::resolved_path(dir);
        if !dir.join(HELPER).is_file() {
            return Err(error(format!("Missing {HELPER} in {}", dir.display())));
        }
        return Ok(Some(dir));
    }
    let mut candidates = vec![home.join(".local/share/markdown-studio/installer")];
    if cfg!(target_os = "macos") {
        let app = "Applications/Markdown Studio.app/Contents/Resources/Studio";
        candidates.push(home.join(app));
        candidates.push(Path::new("/").join(app));
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(prefix) = exe.parent().and_then(Path::parent)
        && exe.parent().is_some_and(|p| p.ends_with("bin"))
    {
        candidates.push(prefix.join("share/markdown-studio/installer"));
    }
    for dir in candidates {
        let helper = dir.join(HELPER);
        if helper.is_file() {
            if rune::folders::canonicalize(&helper).is_ok_and(|path| path == helper) {
                return Ok(Some(dir));
            }
            return Err(error(
                "Check the linked Studio package or pass --studio-source with its trusted directory.",
            ));
        }
    }
    Ok(None)
}

fn run(
    package: &Path,
    home: &Path,
    scope: &[String],
    action: &str,
) -> Result<StudioSummary, Error> {
    let mut output = tempfile::tempfile().map_err(|e| error(e.to_string()))?;
    let stdout = output.try_clone().map_err(|e| error(e.to_string()))?;
    let mut command = Command::new("python3");
    command
        .args(["-IB"])
        .arg(package.join(HELPER))
        .arg(action)
        .current_dir(home)
        .stdin(Stdio::null())
        .stdout(stdout)
        .stderr(Stdio::null());
    command.args(scope);
    let mut child = command
        .spawn()
        .map_err(|e| error(format!("Cannot start the Studio installer: {e}")))?;
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().map_err(|e| error(e.to_string()))? {
            break status;
        }
        if start.elapsed() >= Duration::from_secs(90) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(error(
                "Studio setup timed out. Check the session receipt before retrying.",
            ));
        }
        std::thread::sleep(Duration::from_millis(25));
    };
    output.rewind().map_err(|e| error(e.to_string()))?;
    if output.metadata().map_err(|e| error(e.to_string()))?.len() > 65536 {
        return Err(error("Studio returned an oversized report."));
    }
    let report: StudioSummary = serde_json::from_reader(output.take(65536)).map_err(|_| {
        error("Studio setup returned no valid report. Check the package and Python 3.")
    })?;
    if !status.success()
        || !matches!(
            (action, report.status.as_str()),
            ("plan", "planned") | ("install", "ready") | (_, "skipped")
        )
    {
        return Err(error(format!("Studio setup failed: {}", report.detail)));
    }
    if report
        .changes
        .iter()
        .any(|change| !rune::services::confine::is_plain_relative(Path::new(change)))
    {
        return Err(error("Invalid Studio plan path."));
    }
    Ok(report)
}

pub(crate) fn standalone(
    options: &Options,
    requested: &[String],
    dry_run: bool,
) -> Result<ActionResult, Error> {
    let home = rune::folders::home_dir()
        .and_then(|dir| rune::folders::canonicalize(&dir).ok())
        .ok_or_else(|| error("Studio requires a home directory."))?;
    if crate::cli::hook::live_home_in_proof(&home) {
        return Err(error(
            "A proof scene cannot configure live Studio sessions.",
        ));
    }
    let dir = package(&home, options.studio_source.as_deref())?.ok_or_else(|| {
        error("Install Markdown Studio in Applications or pass --studio-source DIR.")
    })?;
    let _lock = if dry_run {
        None
    } else {
        Some(crate::cli::config::lock_target(&home)?)
    };
    let scope: Vec<_> = requested
        .iter()
        .map(|name| format!("--provider={name}"))
        .collect();
    let preview = run(&dir, &home, &scope, "plan")?;
    let plan = Plan {
        home,
        scope,
        package: Some(dir),
        preview: Some(preview),
    };
    let mut result = ActionResult::new();
    plan.finish(&mut result, dry_run)?;
    Ok(result)
}

impl Plan {
    pub(crate) fn prepare(
        options: &Options,
        source: &Path,
        target: Option<&str>,
        providers: &std::collections::HashMap<String, rune::provider::ProviderConfig>,
        restricted: bool,
        only: Option<&str>,
    ) -> Result<Option<Self>, Error> {
        let Some(home) = rune::folders::home_dir() else {
            return Ok(None);
        };
        let home = rune::folders::canonicalize(&home).unwrap_or(home);
        let destination = Path::new(target.unwrap_or("."));
        let at_home = rune::folders::canonicalize(destination).is_ok_and(|dir| dir == home);
        if !at_home || crate::cli::hook::live_home_in_proof(&home) {
            if options.studio_source.is_some() {
                return Err(error(
                    "Studio setup requires an install into the account home directory.",
                ));
            }
            return Ok(None);
        }
        let selected = only.is_none_or(|p| crate::cli::deploy::only_matches(RULE, p));
        if !selected && options.studio_source.is_some() {
            return Err(error("The selected prefix excludes the Studio rule."));
        }
        let mut plan = Self {
            home,
            scope: Vec::new(),
            package: None,
            preview: None,
        };
        if !selected || options.no_studio {
            return Ok(Some(plan));
        }
        let Some(dir) = package(&plan.home, options.studio_source.as_deref())? else {
            if source.join(RULE).is_file()
                || plan
                    .home
                    .join(".local/share/markdown-studio/sessions.json")
                    .is_file()
            {
                plan.preview = Some(StudioSummary {
                    status: "skipped".into(), harnesses: Vec::new(),
                    detail: "No Studio package found. Install the Mac app or pass --studio-source DIR. Existing session settings are unchanged.".into(),
                    changes: Vec::new(),
                });
            }
            return Ok(Some(plan));
        };
        for (name, provider) in providers {
            if restricted {
                plan.scope.push(format!("--provider={name}"));
            }
            if matches!(name.as_str(), "codex" | "claude" | "opencode" | "gemini")
                && provider.default_target() == format!(".{name}")
                && source.join("build").join(name).is_dir()
            {
                plan.scope.push(format!("--profile={name}"));
            }
        }
        plan.scope.sort();
        plan.preview = Some(run(&dir, &plan.home, &plan.scope, "plan")?);
        plan.package = Some(dir);
        Ok(Some(plan))
    }

    pub(crate) fn finish(self, result: &mut ActionResult, dry_run: bool) -> Result<(), Error> {
        let Some(mut report) = self.preview else {
            return Ok(());
        };
        if !dry_run && result.has_errors() {
            report.status = "skipped".into();
            report.detail = "Skipped Studio because deployment failed.".into();
            report.changes.clear();
        } else if !dry_run
            && report.status == "planned"
            && let Some(source) = self.package
        {
            report = run(&source, &self.home, &self.scope, "install")?;
        }
        for change in &report.changes {
            result.installed.push(DeployedFile {
                provider: "studio".into(),
                source: "Markdown Studio".into(),
                target: self.home.join(change).to_string_lossy().into_owned(),
            });
        }
        result.studio = Some(report);
        Ok(())
    }
}
