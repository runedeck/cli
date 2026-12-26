#![cfg(unix)]

mod support;

use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

const PACKAGE: &str = ".local/share/markdown-studio/installer";
const HELPER: &str = "scripts/rune_install.py";
const RULE: &str = "rules/UseMarkdownStudio.md";
const PROFILE: &str = ".codex/AGENTS.md";
const INSTALLER: &str = r#"
from pathlib import Path
import json, sys
assert sys.flags.isolated and sys.dont_write_bytecode
assert Path.home().resolve() == Path.cwd()
assert sys.argv[2:] == ["--profile=codex", "--provider=codex"]
action = sys.argv[1]
assert action in ("plan", "install")
target = Path(".codex/AGENTS.md")
before = target.read_text()
assert "\n## UseMarkdownStudio\n" not in before
if action == "install":
    target.write_text(before + "\n## UseMarkdownStudio (local)\n\nUse the enrolled command.\n")
print(json.dumps(dict(status="planned" if action=="plan" else "ready",
                      harnesses=["codex"], detail="Studio for codex.", changes=[str(target)])))
"#;

struct Fixture {
    _root: TempDir,
    home: PathBuf,
    source: PathBuf,
}

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("test home");
        let source = root.path().join("core");
        write(
            &source.join("module.yaml"),
            "name: core\nversion: 0.1.0\ndescription: Test rules.\n",
        );
        write(&source.join(RULE), "Use the studio command.\n");
        write(&source.join("rules/Other.md"), "Use this other rule.\n");
        write(
            &source.join(HELPER),
            "raise RuntimeError('A source is not an installer.')",
        );
        write(&home.join(PROFILE), "Existing words.\n");
        write(&home.join(PACKAGE).join(HELPER), INSTALLER);
        Self {
            _root: root,
            home,
            source,
        }
    }

    fn install(&self, target: &Path, options: &[&str]) -> assert_cmd::Command {
        let mut command = support::rune();
        command
            .current_dir(&self.source)
            .env("HOME", &self.home)
            .args(["install", "--json", "--provider", "codex", "--source"])
            .arg(&self.source)
            .arg("--target")
            .arg(target)
            .args(options);
        command
    }

    fn run(&self, options: &[&str]) -> Value {
        let result = self.install(&self.home, options).assert().success();
        serde_json::from_slice(&result.get_output().stdout).unwrap()
    }

    fn studio_only(&self, options: &[&str]) -> assert_cmd::Command {
        write(
            &self.home.join(PACKAGE).join(HELPER),
            &INSTALLER.replace("\"--profile=codex\", ", ""),
        );
        let mut command = support::rune();
        command
            .current_dir(&self.source)
            .env("HOME", &self.home)
            .args(["install", "--studio-only", "--provider", "codex"])
            .args(options);
        command
    }

    fn profile(&self) -> String {
        fs::read_to_string(self.home.join(PROFILE)).unwrap()
    }
}

#[test]
fn studio_setup_is_discoverable_and_previews_never_claim_a_deployment() {
    let f = Fixture::new();
    let mut command = support::rune();
    let missing = command
        .current_dir(&f.home)
        .env("HOME", &f.home)
        .env("PATH", &f.home)
        .args(["studio", "doctor"])
        .assert()
        .failure();
    assert!(String::from_utf8_lossy(&missing.get_output().stderr).contains("--studio-only"));
    let plan = f.studio_only(&["--dry-run"]).assert().success();
    let text = String::from_utf8_lossy(&plan.get_output().stdout);
    assert!(text.contains("1 planned"), "{text}");
    assert_eq!(f.profile(), "Existing words.\n");
}

#[test]
fn studio_only_needs_no_source_or_deck_and_refuses_deck_flags() {
    let f = Fixture::new();
    fs::remove_file(f.source.join("module.yaml")).unwrap();
    f.studio_only(&[]).assert().success();
    assert!(f.profile().contains("## UseMarkdownStudio (local)"));
    for flags in [
        vec!["--source", "."],
        vec!["--target", "."],
        vec!["--no-studio"],
        vec!["--only", RULE],
    ] {
        f.studio_only(&flags).assert().failure();
    }
}

#[test]
fn home_install_previews_and_enrolls_without_duplicate_rules() {
    let f = Fixture::new();
    let preview = f.run(&["--dry-run"]);
    assert_eq!(preview["studio"]["status"], "planned");
    assert_eq!(f.profile(), "Existing words.\n");
    let applied = f.run(&[]);
    assert_eq!(applied["studio"]["status"], "ready");
    assert!(f.profile().contains("Use this other rule."));
}

#[test]
fn exclusion_and_project_targets_do_not_start_the_installer() {
    let f = Fixture::new();
    write(
        &f.home.join(PACKAGE).join(HELPER),
        "raise RuntimeError('must not run')",
    );
    for args in [vec!["--no-studio"], vec!["--only", "rules/Other.md"]] {
        assert!(f.run(&args).get("studio").is_none());
        assert!(!f.profile().contains("UseMarkdownStudio"));
    }
    let project = f.home.join("work");
    fs::create_dir(&project).unwrap();
    f.install(&project, &[]).assert().success();
    assert!(project.join(".codex").join(RULE).is_file());
    f.install(&project, &["--studio-source", "."])
        .assert()
        .failure();
    f.install(&f.home, &["--no-studio", "--studio-source", "."])
        .assert()
        .failure();
}

#[test]
fn explicit_package_is_authoritative_and_bad_plans_fail_before_wiring() {
    let f = Fixture::new();
    let kit = f.home.join("my trusted kit");
    write(&kit.join(HELPER), INSTALLER);
    let helper = f.home.join(PACKAGE).join(HELPER);
    for invalid in [
        "print('not a report')",
        "print('{\"status\":\"planned\",\"detail\":\"bad\",\"harnesses\":[],\"changes\":[\"../outside\"]}')",
        "print('{\"status\":\"planned\",\"detail\":\"bad\",\"harnesses\":[],\"changes\":[]}'); raise SystemExit(1)",
    ] {
        write(&helper, invalid);
        f.install(&f.home, &[]).assert().failure();
        assert_eq!(f.profile(), "Existing words.\n");
    }
    let explicit = f.run(&["--studio-source", kit.to_str().unwrap(), "--only", RULE]);
    assert_eq!(explicit["studio"]["status"], "ready");
}

#[test]
fn automatic_setup_refuses_links_out_of_the_installed_package() {
    let f = Fixture::new();
    let helper = f.home.join(PACKAGE).join(HELPER);
    fs::rename(&helper, f.home.join("outside.py")).unwrap();
    std::os::unix::fs::symlink(f.home.join("outside.py"), &helper).unwrap();
    f.install(&f.home, &[]).assert().failure();
    assert_eq!(f.profile(), "Existing words.\n");
}
