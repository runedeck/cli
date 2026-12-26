use regex::Regex;
use rune::error::{Error, ErrorKind};
use rune::manifest;
use rune::manifest::bundle::is_build_sidecar;
use rune::result::{ActionResult, DeployedFile, PrunedFile, SkipReason, SkippedFile};
use rune::services::confine::{Violation, confine_for_write, is_plain_relative};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::cli::config;
use crate::cli::install::studio;

pub(crate) mod evidence;
mod migration;
pub(crate) mod ontology;
mod recovery;
pub mod wiring;

/// Copy assembled files from build/ to provider target directories.
///
/// Reads `.manifest` from each provider's target to detect user modifications.
/// After copying, writes an updated `.manifest` recording what was deployed.
///
/// ```text
/// New       → copy
/// Unchanged → skip
/// Stale     → copy (source changed since last build)
/// Modified  → skip (unless --force)
/// ```
#[allow(clippy::fn_params_excessive_bools, clippy::too_many_lines)]
#[allow(clippy::too_many_arguments)]
pub fn execute(
    path: &str,
    target: Option<&str>,
    requested_providers: &[String],
    force: bool,
    prune: bool,
    interactive: bool,
    dry_run: bool,
    only: Option<&str>,
) -> Result<ActionResult, Error> {
    execute_install(
        path,
        target,
        requested_providers,
        force,
        prune,
        interactive,
        dry_run,
        only,
        None,
    )
}

#[allow(
    clippy::fn_params_excessive_bools,
    clippy::too_many_lines,
    clippy::too_many_arguments
)]
pub(crate) fn execute_install(
    path: &str,
    target: Option<&str>,
    requested_providers: &[String],
    force: bool,
    prune: bool,
    _interactive: bool,
    dry_run: bool,
    only: Option<&str>,
    options: Option<&studio::Options>,
) -> Result<ActionResult, Error> {
    // A scoped deploy leaves everything else at the target alone: pruning
    // against a filtered key set would quarantine the rest of the module.
    let prune = prune && only.is_none();
    let module_root = Path::new(path);
    require_module_root(module_root)?;
    let mut result = ActionResult::new();

    let merged_config = config::load_merged_config(module_root)?;
    let mut providers = config::load_providers(&merged_config)?;
    let known_providers: HashSet<String> = providers.keys().cloned().collect();

    if requested_providers.is_empty() {
        providers.retain(|_, provider| provider.enabled);
    } else {
        providers =
            filter_requested_providers(&providers, requested_providers).map_err(|error| {
                let source = crate::cli::resolved_path(module_root);
                let fix_command = format!(
                    "cd {} && rune provider",
                    crate::cli::shell_quote(&source.to_string_lossy())
                );
                error
                    .with_code("provider.unknown")
                    .with_fix_command(fix_command)
            })?;
    }

    let module_source_uri = config::load_source_uri(module_root);
    let module_name = if module_source_uri.is_empty() {
        None
    } else {
        Some(module_source_uri)
    };
    let is_consumer = crate::cli::dotrune::exists(module_root);
    let module_deck = module_root
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();

    // Consumer mode (.rune present): the consumer dir IS the target the user wants
    // provider trees written into, so an omitted --target defaults to --source.
    let effective_target: Option<&str> = match target {
        Some(dir) => Some(dir),
        None if is_consumer => Some(path),
        None => None,
    };

    // The consumer's ontology source is resolved before any provider tree is
    // written, so a key that names no usable source fails the whole install.
    let ontology_source = match crate::cli::dotrune::load(module_root)? {
        Some(consumer) => ontology::resolve_source(&consumer, module_root)?,
        None => None,
    };

    // Rule wiring (and its paired skip of codex's redundant on-disk rules)
    // only applies to a home-scope install; a project's instruction files
    // belong to the project. Project-scope installs keep the prior behavior
    // of deploying rules to each provider's rules directory.
    let wire_rules = !dry_run && effective_target.is_none_or(is_home_target);

    migration::check_build_layout(module_root, &providers)?;
    migration::check_writers(
        module_root,
        effective_target,
        &providers,
        &known_providers,
        only,
        force,
    )?;

    // One writer per target: concurrent deploys interleave manifest and tree
    // writes with no way to reconcile afterwards.
    let _target_lock = if dry_run {
        None
    } else {
        Some(config::lock_target(Path::new(
            effective_target.unwrap_or("."),
        ))?)
    };
    // Preflight under the target lock so another Rune writer cannot invalidate it.
    migration::check_writers(
        module_root,
        effective_target,
        &providers,
        &known_providers,
        only,
        force,
    )?;
    let studio = options
        .map(|settings| {
            studio::Plan::prepare(
                settings,
                module_root,
                effective_target,
                &providers,
                !requested_providers.is_empty(),
                only,
            )
        })
        .transpose()?
        .flatten();
    let sessions = studio.as_ref();
    let migration = migration::MigrationPlan::prepare(
        module_root,
        effective_target,
        providers.get("codex"),
        only,
    )?;
    let recovery = if dry_run {
        None
    } else {
        migration
            .as_ref()
            .map(migration::MigrationPlan::begin_recovery)
            .transpose()?
            .flatten()
    };

    for (provider_name, provider_config) in &providers {
        let build_provider_dir = module_root.join("build").join(provider_name);
        if !build_provider_dir.is_dir() {
            continue;
        }

        let mut manifests: HashMap<PathBuf, HashMap<String, manifest::ManifestEntry>> =
            HashMap::new();
        let mut deployed_by_root: HashMap<PathBuf, HashSet<String>> = HashMap::new();

        for target_root in provider_config.target_roots() {
            let target_base = resolve_target_base(target_root, effective_target);
            if let Some(dir) = effective_target {
                validate_target_boundary(&target_base, Path::new(dir))?;
            }
            deployed_by_root.entry(target_base.clone()).or_default();
            if !manifests.contains_key(&target_base) {
                let entries = load_manifest_or_recover(&target_base, only, force)?;
                manifests.insert(target_base.clone(), entries);
            }
        }

        let kinds = if is_consumer {
            rune::provider::ContentKind::DECK_ALL
        } else {
            rune::provider::ContentKind::ALL
        };
        for kind in kinds {
            // Codex reserves `~/.codex/rules/` for `.rules` command policies
            // and never reads deployed markdown; when its rules are wired into
            // AGENTS.md instead, they are not written to disk. The build tree
            // still holds them for the wiring step.
            if wire_rules
                && *kind == rune::provider::ContentKind::Rules
                && provider_config.default_target() == ".codex"
            {
                continue;
            }
            let kind_dir = build_provider_dir.join(kind.as_str());
            if !kind_dir.is_dir() {
                continue;
            }

            let target_base =
                resolve_target_base(provider_config.target_for_kind(*kind), effective_target);
            if let Some(dir) = effective_target {
                validate_target_boundary(&target_base, Path::new(dir))?;
            }

            if !manifests.contains_key(&target_base) {
                let entries = load_manifest_or_recover(&target_base, only, force)?;
                manifests.insert(target_base.clone(), entries);
            }
            let Some(existing_manifest) = manifests.get_mut(&target_base) else {
                continue;
            };
            let deployed_keys = deployed_by_root.entry(target_base.clone()).or_default();

            deploy_provider_kind_files(
                &kind_dir,
                *kind,
                &target_base,
                existing_manifest,
                deployed_keys,
                &mut result,
                provider_name,
                force,
                dry_run,
                only,
                sessions,
            )?;
        }

        // The plugin scaffolding runs after prune so the merged hook table
        // reflects only domains that survive this deploy; the generated
        // keys are pre-seeded so prune spares the existing generated files.
        let plugin_scaffold = provider_config.plugin.as_ref().map(|plugin_name| {
            (
                plugin_name.clone(),
                resolve_target_base(provider_config.default_target(), effective_target),
            )
        });
        if let Some((_, plugin_base)) = &plugin_scaffold {
            let deployed_keys = deployed_by_root.entry(plugin_base.clone()).or_default();
            deployed_keys.insert(".claude-plugin/plugin.json".to_string());
            deployed_keys.insert("hooks/hooks.json".to_string());
        }

        for (target_base, mut existing_manifest) in manifests {
            let mut deployed_keys = deployed_by_root.remove(&target_base).unwrap_or_default();
            // Whole legacy skills are retired only after the replacement succeeds.
            if let Some(plan) = &migration {
                plan.protect_legacy(&target_base, &existing_manifest, &mut deployed_keys);
            }
            if sessions.is_some() {
                deployed_keys.insert(studio::RULE.to_owned());
            }
            if prune {
                prune_stale_files(
                    &target_base,
                    &mut existing_manifest,
                    &deployed_keys,
                    &mut result,
                    provider_name,
                    module_name.as_deref(),
                    is_consumer,
                    &module_deck,
                    force,
                    dry_run,
                );
            }
            if !dry_run
                && let Some((plugin_name, plugin_base)) = &plugin_scaffold
                && *plugin_base == target_base
            {
                deploy_plugin_scaffolding(
                    plugin_name,
                    plugin_base,
                    &build_provider_dir,
                    &mut existing_manifest,
                    &mut deployed_keys,
                    &mut result,
                    provider_name,
                    force,
                    dry_run,
                )?;
            }
            // Harnesses without a rules directory get their rules inlined
            // into their own instruction file. Home-scope installs only: a
            // repo's AGENTS.md belongs to the repo, not to install.
            if wire_rules
                && target_base
                    == resolve_target_base(provider_config.default_target(), effective_target)
            {
                wire_harness_rules(
                    provider_config,
                    &build_provider_dir,
                    &target_base,
                    &mut existing_manifest,
                    &mut result,
                    sessions,
                )?;
            }
            if !dry_run {
                write_manifest(&target_base, &existing_manifest)?;
            }
        }
    }

    if let Some(source) = &ontology_source {
        ontology::deploy(source, effective_target, force, dry_run, only, &mut result)?;
    }

    if prune
        && !dry_run
        && let Some(plan) = migration
    {
        plan.finish(&mut result)?;
    }

    if let Some(recovery) = recovery {
        recovery.commit();
    }

    if let Some(plan) = studio {
        plan.finish(&mut result, dry_run)?;
    }

    if !dry_run {
        evidence::record_completed_install(
            module_root,
            effective_target,
            &providers,
            prune,
            &mut result,
        )?;
    }

    Ok(result)
}

/// Whether an install target is the user's home tree (`~` or an absolute path
/// under it), where wiring another harness's global instruction file is
/// appropriate. Project-scope installs are left untouched.
fn is_home_target(target: &str) -> bool {
    let Some(home) = rune::folders::home_dir() else {
        return false;
    };
    let expanded = if let Some(rest) = target.strip_prefix("~/") {
        home.join(rest)
    } else if target == "~" {
        home.clone()
    } else {
        PathBuf::from(target)
    };
    // Canonicalize both sides: on macOS the home path may resolve through
    // /private symlinks, so a raw compare spuriously fails.
    let canonical_home = rune::folders::canonicalize(&home).unwrap_or(home);
    rune::folders::canonicalize(&expanded).is_ok_and(|resolved| resolved == canonical_home)
}

/// The instruction-file (or config) wiring for one harness, keyed off the
/// provider's `deploy` rules. Codex and Gemini inline the rules into their
/// instruction file; opencode ensures a glob in its `instructions` array.
fn wire_harness_rules(
    provider_config: &rune::provider::ProviderConfig,
    build_provider_dir: &Path,
    target_base: &Path,
    manifest_entries: &mut HashMap<String, manifest::ManifestEntry>,
    result: &mut ActionResult,
    sessions: Option<&studio::Plan>,
) -> Result<(), Error> {
    let deploy_rules = provider_config.deploy.as_deref().unwrap_or_default();
    if !deploy_rules.iter().any(|rule| rule == "rulesync") {
        return Ok(());
    }
    let Some(home) = rune::folders::home_dir() else {
        return Ok(());
    };
    // Rule bodies come from the build tree so wiring is independent of whether
    // rules were also written to a deployed directory.
    let rules_dir = build_provider_dir.join("rules");

    match provider_config.default_target() {
        provider @ (".codex" | ".gemini") => {
            let file = target_base.join(if provider == ".codex" {
                "AGENTS.md"
            } else {
                "GEMINI.md"
            });
            if let Some(block) = wiring::render_block(&rules_dir, sessions.map(|_| file.as_path()))
            {
                wiring::write_block(&file, &block)?;
                record_wiring(manifest_entries, result, &file, &block);
            }
        }
        ".opencode" => {
            // opencode reads the deployed rules directory through a glob in
            // its XDG-scoped config (not ~/.opencode), so the glob points at
            // the deployed dir, and the rules stay deployed to disk.
            let config_file = home.join(".config/opencode/opencode.json");
            let glob = target_base.join("rules").join("*.md");
            wiring::ensure_opencode_instruction(&config_file, &glob.to_string_lossy())?;
            let entry = format!("instructions:{}", glob.display());
            manifest_entries.insert(
                wiring::WIRING_MANIFEST_KEY.to_string(),
                manifest::ManifestEntry {
                    fingerprint: manifest::content_sha256(&entry),
                    provenance: None,
                },
            );
        }
        _ => {}
    }
    Ok(())
}

fn record_wiring(
    manifest_entries: &mut HashMap<String, manifest::ManifestEntry>,
    result: &mut ActionResult,
    file: &Path,
    block: &str,
) {
    manifest_entries.insert(
        wiring::WIRING_MANIFEST_KEY.to_string(),
        manifest::ManifestEntry {
            fingerprint: manifest::content_sha256(block),
            provenance: None,
        },
    );
    result.installed.push(DeployedFile {
        source: "rules (wiring)".to_string(),
        target: file.to_string_lossy().to_string(),
        provider: file
            .parent()
            .and_then(Path::file_name)
            .map_or_default(|name| name.to_string_lossy().to_string()),
    });
}

fn resolve_target_base(target_root: &str, effective_target: Option<&str>) -> PathBuf {
    match effective_target {
        Some(dir) => Path::new(dir).join(target_root),
        None => Path::new(target_root).to_path_buf(),
    }
}

fn canonical_metadata_path(path: &Path, root: &Path) -> Result<(), Error> {
    if !migration::canonical_target(path)?.starts_with(migration::canonical_target(root)?) {
        return Err(Error::new(
            ErrorKind::Validate,
            format!(
                "metadata path {} escapes its deployment root",
                path.display()
            ),
        )
        .with_code("CSI002_INCOMPLETE_IDENTITY"));
    }
    Ok(())
}

/// Whether a manifest key falls under an `--only` prefix. A prefix ending in
/// `/` or `.` matches literally; a bare prefix (`skills/Alpha`) matches only
/// at a path or extension boundary, so `skills/AlphaOther/` stays untouched.
pub(crate) fn only_matches(manifest_key: &str, prefix: &str) -> bool {
    // Providers rename runes during assembly (gemini slugifies
    // SecurityArchitect to security-architect); compare shapes that survive
    // the rename: lowercase with separators dropped.
    let key = normalize_only(manifest_key);
    let prefix = normalize_only(prefix);
    if prefix.ends_with('/') || prefix.ends_with('.') {
        return key.starts_with(&prefix);
    }
    key == prefix
        || key
            .strip_prefix(&prefix)
            .is_some_and(|rest| rest.starts_with('/') || rest.starts_with('.'))
}

// Fold both sides through the same kebab transform providers apply when they
// rename runes (`SecurityArchitect` matches the renamed
// `security-architect`), so distinct names stay distinct — deleting
// separators instead would let `skills/ab` capture `skills/a-b`.
fn normalize_only(value: &str) -> String {
    rune::transform::to_kebab_case(value)
}

/// Deploy one content kind for a single provider.
#[allow(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    clippy::fn_params_excessive_bools
)]
fn deploy_provider_kind_files(
    kind_dir: &Path,
    kind: rune::provider::ContentKind,
    target_base: &Path,
    new_manifest: &mut HashMap<String, manifest::ManifestEntry>,
    deployed_keys: &mut HashSet<String>,
    result: &mut ActionResult,
    provider_name: &str,
    force: bool,
    dry_run: bool,
    only: Option<&str>,
    sessions: Option<&studio::Plan>,
) -> Result<(), Error> {
    let files = collect_files_recursive(kind_dir)?;

    for build_path in files {
        if kind != rune::provider::ContentKind::Hooks
            && is_build_sidecar(build_path.strip_prefix(kind_dir).unwrap_or(&build_path))
        {
            continue;
        }

        let relative = build_path.strip_prefix(kind_dir).unwrap_or(&build_path);
        // A manifest key has `/` between its parts on every platform.
        let relative = manifest::slash_lossy(relative);
        let manifest_key = format!("{kind}/{relative}");
        if manifest_key == studio::RULE && sessions.is_some() {
            deployed_keys.insert(manifest_key);
            continue;
        }
        if only.is_some_and(|prefix| !only_matches(&manifest_key, prefix)) {
            continue;
        }
        deployed_keys.insert(manifest_key.clone());
        let target_path = target_base.join(kind.as_str()).join(&relative);

        // Bytes end-to-end: binary passthrough assets deploy with the same
        // state machine as text, hashed over their raw bytes.
        let build_bytes = deployed_bytes(&build_path).map_err(|e| {
            Error::new(
                ErrorKind::Io,
                format!("cannot read {}: {e}", build_path.display()),
            )
        })?;
        let build_fingerprint = manifest::content_sha256_bytes(&build_bytes);
        let provenance_relative = manifest::provenance_path(&manifest_key);
        let sidecar_source = manifest::sidecar_path(&build_path);
        let has_provenance = sidecar_source
            .symlink_metadata()
            .is_ok_and(|metadata| metadata.is_file())
            && sidecar_source != build_path
            && kind != rune::provider::ContentKind::Hooks;

        if fs::symlink_metadata(&build_path).is_ok_and(|meta| meta.file_type().is_symlink()) {
            let bundle = build_path
                .ancestors()
                .skip(1)
                .take_while(|ancestor| ancestor.starts_with(kind_dir))
                .find(|ancestor| ancestor.join("SKILL.md").is_file())
                .unwrap_or(kind_dir);
            manifest::bundle::contained_symlink_target(bundle, &build_path)
                .map_err(|problem| Error::new(ErrorKind::Validate, problem.message))?;
        }
        let target_bytes = deployed_bytes(&target_path).ok();
        let mut status = manifest::status_bytes(
            target_bytes.as_deref(),
            new_manifest.get(&manifest_key),
            &build_fingerprint,
        );
        if status == manifest::FileStatus::Unchanged
            && !same_entry_semantics(&build_path, &target_path)
        {
            status = manifest::FileStatus::Modified;
        }

        match status {
            manifest::FileStatus::New | manifest::FileStatus::Stale => {
                if !dry_run {
                    ensure_destination_within(&target_path, target_base)?;
                    copy_file(&build_path, &target_path)?;
                }
                // Provenance travels only with content that actually
                // installed; a skipped modified file keeps its old sidecar.
                if has_provenance && !dry_run {
                    let provenance_target = target_base.join(&provenance_relative);
                    ensure_destination_within(&provenance_target, target_base)?;
                    copy_file(&sidecar_source, &provenance_target)?;
                }
                new_manifest.insert(
                    manifest_key,
                    manifest::ManifestEntry {
                        fingerprint: build_fingerprint.clone(),
                        provenance: has_provenance.then(|| provenance_relative.clone()),
                    },
                );
                result.installed.push(DeployedFile {
                    source: build_path.to_string_lossy().to_string(),
                    target: target_path.to_string_lossy().to_string(),
                    provider: provider_name.to_owned(),
                });
            }
            manifest::FileStatus::Unchanged => {
                new_manifest.insert(
                    manifest_key,
                    manifest::ManifestEntry {
                        fingerprint: build_fingerprint.clone(),
                        provenance: has_provenance.then(|| provenance_relative.clone()),
                    },
                );
                result.skipped.push(SkippedFile {
                    target: target_path.to_string_lossy().to_string(),
                    provider: provider_name.to_owned(),
                    reason: SkipReason::Unchanged,
                });
            }
            manifest::FileStatus::Modified => {
                if force {
                    if !dry_run {
                        ensure_destination_within(&target_path, target_base)?;
                        copy_file(&build_path, &target_path)?;
                    }
                    if has_provenance && !dry_run {
                        let provenance_target = target_base.join(&provenance_relative);
                        ensure_destination_within(&provenance_target, target_base)?;
                        copy_file(&sidecar_source, &provenance_target)?;
                    }
                    new_manifest.insert(
                        manifest_key,
                        manifest::ManifestEntry {
                            fingerprint: build_fingerprint.clone(),
                            provenance: has_provenance.then(|| provenance_relative.clone()),
                        },
                    );
                    result.installed.push(DeployedFile {
                        source: build_path.to_string_lossy().to_string(),
                        target: target_path.to_string_lossy().to_string(),
                        provider: provider_name.to_owned(),
                    });
                } else {
                    result.skipped.push(SkippedFile {
                        target: target_path.to_string_lossy().to_string(),
                        provider: provider_name.to_owned(),
                        reason: SkipReason::UserModified,
                    });
                }
            }
        }
    }
    Ok(())
}
/// Generate the plugin-mode scaffolding: the `.claude-plugin/plugin.json`
/// manifest that names the skill namespace, and a plugin-root
/// `hooks/hooks.json` merging every surviving domain hook table (the
/// harness reads only the root file). Both are manifest-tracked so prune
/// and doctor manage them like deployed content. Runs after prune, so the
/// merge sees exactly the domains this deploy keeps; scaffolding ignores
/// `--only` because a partial deploy still needs a coherent plugin.
#[allow(clippy::too_many_arguments, clippy::fn_params_excessive_bools)]
fn deploy_plugin_scaffolding(
    plugin_name: &str,
    plugin_base: &Path,
    build_provider_dir: &Path,
    existing_manifest: &mut HashMap<String, manifest::ManifestEntry>,
    deployed_keys: &mut HashSet<String>,
    result: &mut ActionResult,
    provider_name: &str,
    force: bool,
    dry_run: bool,
) -> Result<(), Error> {
    let plugin_manifest = serde_json::json!({
        "name": plugin_name,
        "description": "Runes deployed by rune",
    });
    let mut manifest_content = serde_json::to_string_pretty(&plugin_manifest).map_err(|error| {
        Error::new(
            ErrorKind::Validate,
            format!("cannot serialize plugin.json: {error}"),
        )
    })?;
    manifest_content.push('\n');
    write_generated_file(
        ".claude-plugin/plugin.json",
        &manifest_content,
        plugin_base,
        existing_manifest,
        result,
        provider_name,
        force,
    )?;

    if let Some(merged) =
        merged_hook_table(plugin_base, build_provider_dir, existing_manifest, result)?
    {
        write_generated_file(
            "hooks/hooks.json",
            &merged,
            plugin_base,
            existing_manifest,
            result,
            provider_name,
            force,
        )?;
    } else if !dry_run {
        // No domain ships hooks any more: retire the stale root table with
        // the same protections as prune — a locally modified table survives
        // unless forced, and removal quarantines to .trash instead of
        // deleting. Dry runs preview only.
        retire_generated_hook_table(plugin_base, existing_manifest, deployed_keys, force);
    }
    Ok(())
}

fn retire_generated_hook_table(
    plugin_base: &Path,
    existing_manifest: &mut HashMap<String, manifest::ManifestEntry>,
    deployed_keys: &mut HashSet<String>,
    force: bool,
) {
    const KEY: &str = "hooks/hooks.json";
    let Some(entry) = existing_manifest.get(KEY) else {
        deployed_keys.remove(KEY);
        return;
    };
    let stale = plugin_base.join(KEY);
    if !force
        && let Ok(current) = fs::read_to_string(&stale)
        && manifest::content_sha256(&current) != entry.fingerprint
    {
        eprintln!(
            "rune deploy: keeping {} (modified locally; pass --force to retire it)",
            stale.display()
        );
        return;
    }
    deployed_keys.remove(KEY);
    existing_manifest.remove(KEY);
    if !stale.is_file() {
        return;
    }
    let stamp = chrono::Utc::now().format("%Y-%m-%d-%H%MZ").to_string();
    let trash_dest = plugin_base.join(".trash").join(&stamp).join(KEY);
    let moved = trash_dest
        .parent()
        .map(fs::create_dir_all)
        .transpose()
        .is_ok()
        && fs::rename(&stale, &trash_dest).is_ok();
    if !moved {
        eprintln!(
            "warning: cannot quarantine {}; leaving it in place",
            stale.display()
        );
    }
}

/// Merge every surviving domain hook table (post-prune manifest entries
/// shaped `hooks/<domain>/hooks.json`) into one event table: per event,
/// entries concatenate in sorted domain order. A user-modified table that no
/// longer parses warns and falls back to the assembled build copy, so a
/// broken local edit can neither abort the deploy nor ship an invalid root
/// table. Returns `None` when no domain ships hooks.
fn merged_hook_table(
    plugin_base: &Path,
    build_provider_dir: &Path,
    existing_manifest: &HashMap<String, manifest::ManifestEntry>,
    result: &mut ActionResult,
) -> Result<Option<String>, Error> {
    let mut domain_tables: Vec<&String> = existing_manifest
        .keys()
        .filter(|key| {
            let mut parts = key.split('/');
            parts.next() == Some("hooks")
                && parts.next().is_some_and(|domain| !domain.is_empty())
                && parts.next() == Some("hooks.json")
                && parts.next().is_none()
        })
        .collect();
    if domain_tables.is_empty() {
        return Ok(None);
    }
    domain_tables.sort();

    let mut merged_events = serde_json::Map::new();
    for key in &domain_tables {
        let deployed_file = plugin_base.join(key);
        let events = match parse_hook_table(&deployed_file) {
            Ok(events) => events,
            Err(deployed_error) => {
                let build_file = build_provider_dir.join(key);
                let fallback = parse_hook_table(&build_file).map_err(|build_error| {
                    Error::new(
                        ErrorKind::Validate,
                        format!("{deployed_error}; build fallback also failed: {build_error}"),
                    )
                })?;
                result.warnings.push(format!(
                    "{deployed_error}; using the assembled copy for the merged hook table"
                ));
                fallback
            }
        };
        for (event, source) in events {
            let slot = merged_events
                .entry(event)
                .or_insert_with(|| serde_json::Value::Array(Vec::new()));
            if let Some(target) = slot.as_array_mut() {
                target.extend(source);
            }
        }
    }
    if merged_events.is_empty() {
        return Ok(None);
    }
    let merged = serde_json::json!({ "hooks": merged_events });
    let mut rendered = serde_json::to_string_pretty(&merged).map_err(|error| {
        Error::new(
            ErrorKind::Validate,
            format!("cannot serialize merged hooks.json: {error}"),
        )
    })?;
    rendered.push('\n');
    Ok(Some(rendered))
}

/// Parse one domain hook table into its event arrays, rejecting shapes the
/// harness would not load.
fn parse_hook_table(file: &Path) -> Result<Vec<(String, Vec<serde_json::Value>)>, String> {
    let content = fs::read_to_string(file)
        .map_err(|error| format!("cannot read {}: {error}", file.display()))?;
    let document: serde_json::Value = serde_json::from_str(&content)
        .map_err(|error| format!("invalid {}: {error}", file.display()))?;
    let Some(events) = document.get("hooks").and_then(serde_json::Value::as_object) else {
        return Err(format!(
            "{}: expected a top-level \"hooks\" object",
            file.display()
        ));
    };
    let mut parsed = Vec::new();
    for (event, entries) in events {
        let Some(source) = entries.as_array() else {
            return Err(format!(
                "{}: event \"{event}\" must hold an array of hook entries",
                file.display()
            ));
        };
        parsed.push((event.clone(), source.clone()));
    }
    Ok(parsed)
}

/// Write one generated file with the same status discipline as deployed
/// content: user modifications survive unless forced, and the manifest
/// records the fingerprint.
fn write_generated_file(
    relative: &str,
    content: &str,
    plugin_base: &Path,
    existing_manifest: &mut HashMap<String, manifest::ManifestEntry>,
    result: &mut ActionResult,
    provider_name: &str,
    force: bool,
) -> Result<(), Error> {
    let manifest_key = relative.to_string();
    let target_path = plugin_base.join(relative);
    let fingerprint = manifest::content_sha256(content);
    let target_content = fs::read_to_string(&target_path).ok();
    let status = manifest::status(
        target_content.as_deref(),
        existing_manifest.get(&manifest_key),
        &fingerprint,
    );

    let write = match status {
        manifest::FileStatus::New | manifest::FileStatus::Stale => true,
        manifest::FileStatus::Modified if force => true,
        manifest::FileStatus::Unchanged => {
            result.skipped.push(SkippedFile {
                target: target_path.to_string_lossy().to_string(),
                provider: provider_name.to_owned(),
                reason: SkipReason::Unchanged,
            });
            existing_manifest.insert(
                manifest_key,
                manifest::ManifestEntry {
                    fingerprint,
                    provenance: None,
                },
            );
            return Ok(());
        }
        manifest::FileStatus::Modified => {
            result.skipped.push(SkippedFile {
                target: target_path.to_string_lossy().to_string(),
                provider: provider_name.to_owned(),
                reason: SkipReason::UserModified,
            });
            return Ok(());
        }
    };
    if write {
        ensure_destination_within(&target_path, plugin_base)?;
        if let Some(parent) = target_path.parent() {
            fs::create_dir_all(parent).map_err(|error| {
                Error::new(
                    ErrorKind::Io,
                    format!("cannot create {}: {error}", parent.display()),
                )
            })?;
        }
        config::write_atomic(&target_path, content)?;
        existing_manifest.insert(
            manifest_key,
            manifest::ManifestEntry {
                fingerprint,
                provenance: None,
            },
        );
        result.installed.push(DeployedFile {
            source: "generated".to_string(),
            target: target_path.to_string_lossy().to_string(),
            provider: provider_name.to_owned(),
        });
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
#[allow(clippy::too_many_lines)]
fn prune_stale_files(
    target_base: &Path,
    existing_manifest: &mut HashMap<String, manifest::ManifestEntry>,
    deployed_keys: &HashSet<String>,
    result: &mut ActionResult,
    provider_name: &str,
    module_name: Option<&str>,
    is_consumer: bool,
    module_deck: &str,
    force: bool,
    dry_run: bool,
) {
    let stale_keys: Vec<String> = existing_manifest
        .iter()
        .filter(|(key, _)| !deployed_keys.contains(*key))
        .filter(|(key, _)| {
            ["agents/", "skills/", "rules/", "hooks/"]
                .iter()
                .any(|prefix| key.starts_with(prefix))
        })
        .filter(|(key, _)| {
            let confined = is_plain_relative(Path::new(key));
            if !confined {
                eprintln!("rune prune: ignoring malformed manifest key {key}");
            }
            confined
        })
        .filter(|(key, entry)| {
            if key.starts_with("hooks/") && !is_consumer {
                key.starts_with(&format!("hooks/{module_deck}/"))
            } else {
                is_owned_by_module(entry, target_base, module_name)
            }
        })
        .map(|(key, _)| key.clone())
        .collect();

    if stale_keys.is_empty() {
        return;
    }

    let stamp = chrono::Utc::now().format("%Y-%m-%d-%H%MZ").to_string();
    let trash_root = target_base.join(".trash").join(&stamp);
    let mut skipped_modified = 0;
    let mut pruned_count = 0;

    for stale_key in &stale_keys {
        let stale_path = target_base.join(stale_key);
        let trash_dest = trash_root.join(stale_key);

        // Refuse to prune a file whose on-disk content no longer matches the
        // recorded fingerprint: that signals local edits the user might want
        // to keep. Bytes-based so a locally modified (or non-UTF-8) binary is
        // protected too. --force overrides both deploy and prune protection.
        if !force
            && fs::symlink_metadata(&stale_path).is_ok()
            && let Some(expected) = existing_manifest
                .get(stale_key)
                .map(|entry| entry.fingerprint.clone())
            && let Ok(current) = deployed_bytes(&stale_path)
            && manifest::content_sha256_bytes(&current) != expected
        {
            eprintln!(
                "rune prune: skipping {} (modified locally; pass --force to prune)",
                stale_path.display()
            );
            skipped_modified += 1;
            continue;
        }

        if dry_run {
            eprintln!(
                "rune prune: would move {} -> {}",
                stale_path.display(),
                trash_dest.display()
            );
            pruned_count += 1;
            continue;
        }

        if let Some(parent) = trash_dest.parent()
            && let Err(error) = fs::create_dir_all(parent)
        {
            eprintln!(
                "warning: cannot create quarantine dir {}: {error}",
                parent.display()
            );
            continue;
        }

        if fs::symlink_metadata(&stale_path).is_ok() {
            if let Err(error) = fs::rename(&stale_path, &trash_dest) {
                eprintln!(
                    "warning: cannot quarantine {}: {error}",
                    stale_path.display()
                );
                continue;
            }
            prune_empty_parents(stale_path.parent(), target_base);
        }

        // Quarantine the sidecar under either naming scheme: current
        // full-filename first, then the legacy stem name older deployments
        // wrote.
        for provenance_rel in [
            manifest::provenance_path(stale_key),
            manifest::legacy_provenance_path(stale_key),
        ] {
            let provenance_path = target_base.join(&provenance_rel);
            if provenance_path.is_file() {
                let provenance_trash = trash_root.join(&provenance_rel);
                if let Some(parent) = provenance_trash.parent() {
                    let _ = fs::create_dir_all(parent);
                }
                let _ = fs::rename(&provenance_path, &provenance_trash);
                prune_empty_parents(provenance_path.parent(), target_base);
            }
        }

        existing_manifest.remove(stale_key);
        pruned_count += 1;
        result.pruned.push(PrunedFile {
            target: stale_path.to_string_lossy().to_string(),
            provider: provider_name.to_owned(),
        });
    }

    let action = if dry_run { "would move" } else { "moved" };
    if pruned_count > 0 {
        let entry_label = if pruned_count == 1 {
            "entry"
        } else {
            "entries"
        };
        eprintln!(
            "rune prune: {action} {pruned_count} stale {entry_label} to {}/.trash/{}/; recoverable via mv",
            target_base.display(),
            stamp
        );
    }
    if skipped_modified > 0 {
        let entry_label = if skipped_modified == 1 {
            "entry"
        } else {
            "entries"
        };
        eprintln!(
            "rune prune: skipped {skipped_modified} modified {entry_label}; pass --force to prune"
        );
    }
}

/// Keep only the provider entries the user requested. Each requested name is
/// resolved by provider key, explicit alias, then unambiguous target directory.
/// Unknown names produce a single error listing all available choices.
fn filter_requested_providers(
    providers: &HashMap<String, rune::provider::ProviderConfig>,
    requested: &[String],
) -> Result<HashMap<String, rune::provider::ProviderConfig>, Error> {
    let names =
        rune::provider::resolve_requested_names(providers, requested).map_err(Error::config)?;
    Ok(names
        .into_iter()
        .map(|name| {
            let config = providers[&name].clone();
            (name, config)
        })
        .collect())
}

/// Refuse to operate on a path that isn't a rune source root or a consumer
/// quest. A consumer target (one with `.rune`) is a valid `--source` for
/// install and deploy; the assemble step has already turned its manifest
/// into a `Vec<SourceFile>` by the time deploy runs.
fn require_module_root(module_root: &Path) -> Result<(), Error> {
    if !module_root.is_dir() {
        return Err(Error::new(
            ErrorKind::Io,
            format!("source directory not found: {}", module_root.display()),
        ));
    }
    if !module_root.join("module.yaml").is_file() && !crate::cli::dotrune::exists(module_root) {
        return Err(Error::new(
            ErrorKind::Config,
            format!(
                "no module.yaml or .rune at {}; --source must point to a rune source or consumer target",
                module_root.display()
            ),
        ));
    }
    Ok(())
}

/// Verify the resolved target path stays within the specified base directory.
/// Containment is checked against the deepest existing ancestor BEFORE any
/// directory is created, so an escaping path never mutates the filesystem.
fn validate_target_boundary(target_path: &Path, base_directory: &Path) -> Result<(), Error> {
    let resolved_target = migration::canonical_target(target_path)?;
    let resolved_base = migration::canonical_target(base_directory)?;

    if !resolved_target.starts_with(&resolved_base) {
        return Err(Error::new(
            ErrorKind::Config,
            format!(
                "target path escapes base directory: {} resolves outside {}",
                target_path.display(),
                resolved_base.display()
            ),
        ));
    }
    Ok(())
}

/// Load the previously deployed `.manifest` from a provider's target
/// directory. Only a missing file means an empty manifest; any other read
/// failure fails closed, because an empty manifest reclassifies every
/// deployed file as New and clears the way to overwrite it.
pub(crate) fn load_deployed_manifest(
    target_base: &Path,
) -> Result<HashMap<String, manifest::ManifestEntry>, Error> {
    let manifest_path = target_base.join(".manifest");
    let content = match fs::read_to_string(&manifest_path) {
        Ok(content) => content,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(HashMap::new());
        }
        Err(error) => {
            return Err(Error::new(
                ErrorKind::Io,
                format!("cannot read {}: {error}", manifest_path.display()),
            ));
        }
    };
    manifest::read(&content).map_err(|error| {
        Error::new(
            ErrorKind::Config,
            format!("corrupt .manifest at {}: {error}", manifest_path.display()),
        )
    })
}

/// A corrupt manifest requires a forced full deploy. Filtered recovery remains
/// forbidden because it would drop every entry outside the selected prefix.
fn load_manifest_or_recover(
    target_base: &Path,
    only: Option<&str>,
    force: bool,
) -> Result<HashMap<String, manifest::ManifestEntry>, Error> {
    match load_deployed_manifest(target_base) {
        Ok(entries) => Ok(entries),
        Err(error) if error.kind() == ErrorKind::Io => Err(error),
        Err(error) if only.is_some() => Err(Error::new(
            ErrorKind::Config,
            format!("a filtered deploy cannot rebuild the corrupt manifest: {error}"),
        )
        .with_code("install.manifest_corrupt")),
        Err(error) if force => {
            eprintln!("warning: {error}; rebuilding manifest from this deploy");
            Ok(HashMap::new())
        }
        Err(error) => Err(Error::new(
            ErrorKind::Config,
            format!("the deploy cannot use the corrupt manifest: {error}"),
        )
        .with_code("install.manifest_corrupt")),
    }
}

/// Write `.manifest` to the provider's target directory after deployment.
fn write_manifest(
    target_base: &Path,
    entries: &HashMap<String, manifest::ManifestEntry>,
) -> Result<(), Error> {
    let yaml = manifest::write(entries)
        .map_err(|e| Error::new(ErrorKind::Io, format!("failed to serialize manifest: {e}")))?;

    fs::create_dir_all(target_base).map_err(|e| {
        Error::new(
            ErrorKind::Io,
            format!("cannot create {}: {e}", target_base.display()),
        )
    })?;

    let manifest_path = target_base.join(".manifest");
    if !manifest_path
        .symlink_metadata()
        .is_ok_and(|metadata| metadata.is_symlink())
        && fs::read_to_string(&manifest_path).is_ok_and(|current| current == yaml)
    {
        return Ok(());
    }
    config::write_atomic(&manifest_path, &yaml)
}

/// Verify that writing `target_path` cannot escape `base`: the deepest
/// existing ancestor must canonicalize inside the base directory, and a
/// symlink there is refused. `copy_file` unlinks a symlink at the
/// destination itself instead of writing through it, so for that case the
/// directory the file lands in is what gets confined.
fn ensure_destination_within(target_path: &Path, base: &Path) -> Result<(), Error> {
    fs::create_dir_all(base).map_err(|error| {
        Error::new(
            ErrorKind::Io,
            format!("cannot create {}: {error}", base.display()),
        )
    })?;
    let destination = if fs::symlink_metadata(target_path)
        .is_ok_and(|metadata| metadata.file_type().is_symlink())
    {
        target_path.parent().unwrap_or(base)
    } else {
        target_path
    };
    confine_for_write(base, destination).map_err(|violation| match violation {
        Violation::Escape { resolved, .. } => Error::new(
            ErrorKind::Config,
            format!(
                "destination escapes target: {} resolves to {}",
                target_path.display(),
                resolved.display()
            ),
        ),
        Violation::Symlink { link, .. } => Error::new(
            ErrorKind::Config,
            format!(
                "destination escapes target: {} resolves through the symlink {}",
                target_path.display(),
                link.display()
            ),
        ),
        other => Error::new(ErrorKind::Io, other),
    })
}

#[cfg(unix)]
fn create_deployed_symlink(link: &Path, target: &Path) -> Result<(), Error> {
    std::os::unix::fs::symlink(link, target)
        .map_err(|error| Error::new(ErrorKind::Io, error.to_string()))
}

#[cfg(not(unix))]
fn create_deployed_symlink(_link: &Path, _target: &Path) -> Result<(), Error> {
    Err(Error::new(
        ErrorKind::Validate,
        "symbolic link deployment is unsupported on this platform",
    ))
}

/// Copy a file, creating parent directories as needed.
fn copy_file(source: &Path, target: &Path) -> Result<(), Error> {
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).map_err(|e| {
            Error::new(
                ErrorKind::Io,
                format!("cannot create {}: {e}", parent.display()),
            )
        })?;
    }
    if fs::symlink_metadata(source).is_ok_and(|meta| meta.file_type().is_symlink()) {
        let link =
            fs::read_link(source).map_err(|error| Error::new(ErrorKind::Io, error.to_string()))?;
        if fs::symlink_metadata(target).is_ok() {
            fs::remove_file(target)
                .map_err(|error| Error::new(ErrorKind::Io, error.to_string()))?;
        }
        return create_deployed_symlink(&link, target);
    }
    if fs::symlink_metadata(target).is_ok_and(|meta| meta.file_type().is_symlink()) {
        fs::remove_file(target).map_err(|error| Error::new(ErrorKind::Io, error.to_string()))?;
    }
    fs::copy(source, target).map_err(|e| {
        Error::new(
            ErrorKind::Io,
            format!(
                "cannot copy {} -> {}: {e}",
                source.display(),
                target.display()
            ),
        )
    })?;
    Ok(())
}

/// Recursively collect all files in a directory.
fn collect_files_recursive(dir: &Path) -> Result<Vec<std::path::PathBuf>, Error> {
    let mut files = Vec::new();

    let entries = fs::read_dir(dir)
        .map_err(|e| Error::new(ErrorKind::Io, format!("cannot read {}: {e}", dir.display())))?;

    for entry in entries {
        let entry =
            entry.map_err(|e| Error::new(ErrorKind::Io, format!("directory entry error: {e}")))?;

        let path = entry.path();
        if entry
            .file_type()
            .map_err(|error| Error::new(ErrorKind::Io, error.to_string()))?
            .is_dir()
        {
            files.extend(collect_files_recursive(&path)?);
        } else {
            files.push(path);
        }
    }

    files.sort();
    Ok(files)
}

fn deployed_bytes(path: &Path) -> std::io::Result<Vec<u8>> {
    if fs::symlink_metadata(path)?.file_type().is_symlink() {
        Ok(fs::read_link(path)?.as_os_str().as_encoded_bytes().to_vec())
    } else {
        fs::read(path)
    }
}

fn same_entry_semantics(left: &Path, right: &Path) -> bool {
    let (Ok(left), Ok(right)) = (fs::symlink_metadata(left), fs::symlink_metadata(right)) else {
        return false;
    };
    let same_kind = left.file_type().is_symlink() == right.file_type().is_symlink();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if same_kind
            && !left.file_type().is_symlink()
            && left.permissions().mode() & 0o111 != right.permissions().mode() & 0o111
        {
            return false;
        }
    }
    same_kind
}

/// Check if a stale manifest entry was installed by the current module.
///
/// Reads the provenance sidecar and compares the recorded source URI to the
/// current module's identity. Missing or unreadable provenance means
/// ownership is unknown, and unknown ownership is never pruned.
///
/// Matching is structured: both source URIs are parsed into `(host, owner, repo)`
/// tuples and compared as tuples. Bare-name equality is used only when both
/// inputs fail to parse as URLs. This prevents two modules named `rune-core`
/// at different repositories from incorrectly pruning each other's deployed
/// files, and stops `Prompts` from matching `PublishPrompts` via a substring.
pub(crate) fn is_owned_by_module(
    entry: &manifest::ManifestEntry,
    target_base: &Path,
    module_name: Option<&str>,
) -> bool {
    let Some(module) = module_name else {
        return true;
    };

    // Unknown ownership fails closed: pruning on a missing or unreadable
    // sidecar would let one module quarantine another module's files.
    let Some(provenance_relative) = &entry.provenance else {
        return false;
    };

    let provenance_path = target_base.join(provenance_relative);
    let Ok(sidecar) = manifest::provenance::read(&provenance_path) else {
        return false;
    };

    let source_uri = &sidecar
        .provenance
        .predicate
        .build_definition
        .external_parameters
        .source;

    match (parse_repo(source_uri), parse_repo(module)) {
        (Some(a), Some(b)) => a == b,
        (None, None) => source_uri == module,
        _ => false,
    }
}

/// Remove empty parent directories walking up from `start` toward `stop`.
///
/// Stops as soon as a non-empty directory is encountered or the walk reaches
/// `stop` (or escapes the `stop` subtree). The `stop` directory itself is
/// never removed, so this cannot delete the provider target root.
fn prune_empty_parents(start: Option<&Path>, stop: &Path) {
    let mut current = start;
    while let Some(directory) = current {
        if directory == stop || !directory.starts_with(stop) {
            break;
        }
        let is_empty = fs::read_dir(directory).is_ok_and(|mut iter| iter.next().is_none());
        if !is_empty {
            break;
        }
        if fs::remove_dir(directory).is_err() {
            break;
        }
        current = directory.parent();
    }
}

/// Parse a GitHub-style repository URI into `(host, owner, repo)`.
///
/// Accepts `https://host/owner/repo`, `https://host/owner/repo.git`,
/// `git@host:owner/repo`, `git@host:owner/repo.git`, with or without a
/// trailing slash. Returns `None` for bare-name strings, which the caller
/// then compares with literal equality.
fn parse_repo(s: &str) -> Option<(String, String, String)> {
    static REPO_RE: OnceLock<Regex> = OnceLock::new();
    let re = REPO_RE.get_or_init(|| {
        Regex::new(r"^(?:https?://|git@)([^/:]+)[:/]([^/]+)/([^/.]+?)(?:\.git)?/?$")
            .expect("repo regex compiles")
    });
    let captures = re.captures(s)?;
    Some((
        captures.get(1)?.as_str().to_string(),
        captures.get(2)?.as_str().to_string(),
        captures.get(3)?.as_str().to_string(),
    ))
}

#[cfg(test)]
mod tests;
