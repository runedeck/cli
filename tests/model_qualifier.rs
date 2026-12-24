//! Integration tests for model-level qualifier resolution (#60, Phase 1).
//!
//! Resolution precedence is `user/` > `provider/<model>/` > `provider/` >
//! base. A file placed in a model qualifier directory must override the base
//! for the matching provider+model and must not silently disappear.
mod support;

use assert_cmd::Command;
use std::fs;
use std::path::Path;

fn rune() -> Command {
    support::rune()
}

fn scaffold(root: &Path) {
    fs::write(
        root.join("module.yaml"),
        "name: model-fixture\nversion: 0.1.0\ndescription: model qualifier fixture\nevents: []\n",
    )
    .unwrap();
    fs::write(root.join("defaults.yaml"), "").unwrap();
}

fn write_rule(root: &Path, relative: &str, body: &str) {
    let path = root.join("rules").join(relative);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(
        path,
        format!("---\nname: Base\ndescription: r\n---\n\n{body}\n"),
    )
    .unwrap();
}

fn assemble(module: &Path) {
    rune()
        .args(["assemble", "--source", module.to_str().unwrap()])
        .assert()
        .success();
}

#[test]
fn model_variant_overrides_base_for_matching_model() {
    let module = tempfile::tempdir().unwrap();
    scaffold(module.path());
    write_rule(module.path(), "Base.md", "BASE BODY");
    // claude's default model is claude-opus-4-6 (from embedded defaults).
    write_rule(
        module.path(),
        "claude/claude-opus-4-6/Base.md",
        "OPUS VARIANT BODY",
    );

    assemble(module.path());

    let claude = fs::read_to_string(module.path().join("build/claude/rules/Base.md")).unwrap();
    assert!(
        claude.contains("OPUS VARIANT BODY"),
        "claude (model claude-opus-4-6) must get the model variant: {claude}"
    );

    // gemini's default model is gemini-2.5-pro, so the claude-opus variant
    // must not leak into the gemini build.
    let gemini = fs::read_to_string(module.path().join("build/gemini/rules/Base.md")).unwrap();
    assert!(
        gemini.contains("BASE BODY"),
        "gemini must fall back to the base body: {gemini}"
    );
}

#[test]
fn user_variant_wins_over_model_variant() {
    let module = tempfile::tempdir().unwrap();
    scaffold(module.path());
    write_rule(module.path(), "Base.md", "BASE BODY");
    write_rule(
        module.path(),
        "claude/claude-opus-4-6/Base.md",
        "OPUS VARIANT BODY",
    );
    write_rule(module.path(), "user/Base.md", "USER VARIANT BODY");

    assemble(module.path());

    let claude = fs::read_to_string(module.path().join("build/claude/rules/Base.md")).unwrap();
    assert!(
        claude.contains("USER VARIANT BODY"),
        "user/ must win over the model qualifier: {claude}"
    );
}

#[test]
fn model_only_file_is_deployed_not_dropped() {
    let module = tempfile::tempdir().unwrap();
    scaffold(module.path());
    write_rule(module.path(), "Base.md", "BASE BODY");
    write_rule(
        module.path(),
        "claude/claude-opus-4-6/OpusOnly.md",
        "OPUS ONLY BODY",
    );

    assemble(module.path());

    assert!(
        module
            .path()
            .join("build/claude/rules/OpusOnly.md")
            .is_file(),
        "a model-only file must deploy for its provider, not silently vanish"
    );
    assert!(
        !module
            .path()
            .join("build/gemini/rules/OpusOnly.md")
            .exists(),
        "a claude model-only file must not deploy for gemini"
    );
}

#[test]
fn model_override_flag_selects_variant() {
    let module = tempfile::tempdir().unwrap();
    scaffold(module.path());
    write_rule(module.path(), "Base.md", "BASE BODY");
    write_rule(
        module.path(),
        "claude/claude-sonnet-4-6/Base.md",
        "SONNET VARIANT BODY",
    );

    // Default model is claude-opus-4-6, so without --model the sonnet variant
    // is not selected; with --model claude-sonnet-4-6 it wins.
    rune()
        .args([
            "assemble",
            "--source",
            module.path().to_str().unwrap(),
            "--model",
            "claude-sonnet-4-6",
        ])
        .assert()
        .success();

    let claude = fs::read_to_string(module.path().join("build/claude/rules/Base.md")).unwrap();
    assert!(
        claude.contains("SONNET VARIANT BODY"),
        "--model claude-sonnet-4-6 must select the sonnet variant: {claude}"
    );
}

#[test]
fn astra_selects_its_rule_and_skill_without_changing_other_providers() {
    let module = tempfile::tempdir().unwrap();
    let root = module.path();
    scaffold(root);
    for (layer, text) in [
        ("", "BASE"),
        ("codex/", "CODEX"),
        ("codex/gpt-5.5/", "DEFAULT"),
        ("codex/gpt-6.3-astra/", "ASTRA"),
    ] {
        write_rule(root, &format!("{layer}Base.md"), text);
        let skill = root.join("skills/Example").join(layer);
        fs::create_dir_all(&skill).unwrap();
        let metadata = if layer.is_empty() {
            "name: Example\ndescription: Example skill"
        } else {
            "mode: replace"
        };
        fs::write(
            skill.join("SKILL.md"),
            format!("---\n{metadata}\n---\n\n{text}\n"),
        )
        .unwrap();
    }

    let check = |provider: &str, expected: &str| {
        for file in ["rules/Base.md", "skills/Example/SKILL.md"] {
            let path = root.join("build").join(provider).join(file);
            let text = fs::read_to_string(path).unwrap();
            assert_eq!(text.lines().last(), Some(expected), "{provider}/{file}");
        }
    };
    assemble(root);
    check("codex", "DEFAULT");
    rune()
        .args(["assemble", "--model", "gpt-6.3-astra", "--source"])
        .arg(root)
        .assert()
        .success();
    check("codex", "ASTRA");
    check("gemini", "BASE");
}

#[test]
fn each_claude_model_gets_only_its_own_rule() {
    let module = tempfile::tempdir().unwrap();
    let root = module.path();
    scaffold(root);
    write_rule(root, "Base.md", "BASE");
    write_rule(root, "claude/claude-opus-5-6/Base.md", "OPUS");
    write_rule(root, "claude/claude-fable-5-2/Base.md", "FABLE");

    for (model, expected) in [("claude-opus-5-6", "OPUS"), ("claude-fable-5-2", "FABLE")] {
        rune()
            .args(["assemble", "--model", model, "--source"])
            .arg(root)
            .assert()
            .success();
        let text = fs::read_to_string(root.join("build/claude/rules/Base.md")).unwrap();
        assert_eq!(text.lines().last(), Some(expected), "{model}");
    }
}

#[test]
fn claude_rule_keeps_its_path_scope() {
    let module = tempfile::tempdir().unwrap();
    let root = module.path();
    scaffold(root);
    write_rule(root, "Base.md", "BASE BODY");
    let variant = root.join("rules/claude/Base.md");
    fs::create_dir_all(variant.parent().unwrap()).unwrap();
    fs::write(
        variant,
        "---\nmode: append\npaths:\n    - \"**/skills/**\"\n    - \"**/docs/**\"\n---\n",
    )
    .unwrap();

    assemble(root);

    let read = |provider: &str| {
        fs::read_to_string(root.join("build").join(provider).join("rules/Base.md")).unwrap()
    };
    let claude = read("claude");
    let (header, _) = claude
        .strip_prefix("---\n")
        .and_then(|rest| rest.split_once("\n---\n"))
        .unwrap_or_else(|| panic!("the Claude rule has no metadata: {claude}"));
    let metadata: serde_yaml::Value = serde_yaml::from_str(header).unwrap();
    assert_eq!(metadata["paths"][0], "**/skills/**");
    assert_eq!(metadata["paths"][1], "**/docs/**");
    assert!(metadata.get("mode").is_none(), "{claude}");
    assert!(claude.contains("BASE BODY"), "{claude}");
    let gemini = read("gemini");
    assert!(!gemini.contains("paths"), "{gemini}");
}

#[test]
fn unsupported_overrides_leave_the_build_and_target_untouched() {
    let module = tempfile::tempdir().unwrap();
    let root = module.path();
    scaffold(root);
    write_rule(root, "Base.md", "BASE");
    fs::create_dir(root.join("build")).unwrap();
    let previous = root.join("build/previous");
    fs::write(&previous, "previous build").unwrap();
    for args in [
        &["assemble", "--model", "gpt-6.3-astr"][..],
        &[
            "install",
            "--provider",
            "codexcli",
            "--model",
            "gemini-2.5-pro",
        ],
    ] {
        let output = rune()
            .current_dir(root)
            .args(args)
            .args(["--json", "--source"])
            .arg(root)
            .assert()
            .failure();
        let error: serde_json::Value = serde_json::from_slice(&output.get_output().stdout).unwrap();
        assert_eq!(error["code"], "model.unknown");
        assert_eq!(fs::read_to_string(&previous).unwrap(), "previous build");
        assert!(!root.join(".codex").exists());
    }
}

#[test]
fn explicit_models_respect_the_source_registry_and_opt_in_providers() {
    let module = tempfile::tempdir().unwrap();
    let root = module.path();
    scaffold(root);
    write_rule(root, "Base.md", "BASE");
    write_rule(root, "codex/local-model/Base.md", "LOCAL");
    fs::write(
        root.join("config.yaml"),
        "providers:\n  codex:\n    enabled: false\n",
    )
    .unwrap();
    fs::create_dir(root.join("config")).unwrap();
    let registry = root.join("config/models.yaml");
    fs::write(&registry, "codex: [local-model]\n").unwrap();
    let install = |model: &str| {
        let mut command = rune();
        command
            .args(["install", "--source"])
            .arg(root)
            .arg("--target")
            .arg(root)
            .args(["--model", model]);
        command
    };
    rune()
        .args(["assemble", "--model", "local-model", "--source"])
        .arg(root)
        .assert()
        .success();
    assert!(
        fs::read_to_string(root.join("build/codex/rules/Base.md"))
            .unwrap()
            .contains("LOCAL")
    );
    install("local-model").assert().failure();
    install("gpt-6.3-astra")
        .args(["--provider", "codex"])
        .assert()
        .failure();
    install("local-model")
        .args(["--provider", "codexcli", "--provider", "gemini"])
        .assert()
        .success();
    assert!(
        fs::read_to_string(root.join(".codex/rules/Base.md"))
            .unwrap()
            .contains("LOCAL")
    );
    fs::write(registry, "codex: [").unwrap();
    install("gpt-6.3-astra")
        .args(["--provider", "codex"])
        .assert()
        .failure();
}

#[test]
fn unknown_subdirectory_in_qualifier_dir_warns_and_skips() {
    let module = tempfile::tempdir().unwrap();
    scaffold(module.path());
    write_rule(module.path(), "Base.md", "BASE BODY");
    // A non-model subdirectory inside the claude qualifier directory. Phase 1
    // warns and skips it (rather than silently dropping or hard-failing).
    fs::create_dir_all(module.path().join("rules/claude/not-a-model")).unwrap();
    fs::write(
        module.path().join("rules/claude/not-a-model/Stray.md"),
        "stray\n",
    )
    .unwrap();

    let output = rune()
        .args(["assemble", "--source", module.path().to_str().unwrap()])
        .assert()
        .success();
    let stderr = String::from_utf8_lossy(&output.get_output().stderr).into_owned();
    assert!(
        stderr.contains("not-a-model"),
        "the skipped directory must be named in a warning: {stderr}"
    );
    assert!(
        !module.path().join("build/claude/rules/Stray.md").exists(),
        "the stray file must not be deployed"
    );
}
