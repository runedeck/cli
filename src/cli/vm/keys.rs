//! The key stage: the VM's two hub keys from the owning account's store
//! into the guest, and the harness settings that read them. Only the
//! owner's `up` in a terminal reaches it. A key goes from the secret reader
//! into memory, to the hub in a request header, and to the guest on stdin;
//! never into an argument list, a report or a file of the host.

use std::fmt::Write as _;

use rune::error::{Error, ErrorKind};
use rune::ontology::{LaunchProfile, ProfileEnvValue, ResolvedConfig};
use serde_json::Value as Json;

use super::lima;
use super::template;
use crate::cli::launch::check::{FAMILIES, fetch_model_ids, root_certs_from};
use crate::cli::launch::secrets::{SecretSource, SecretspecBinary};

/// The harnesses that get a key, in the order `keys.sh` reads them.
pub(crate) const HARNESSES: [&str; 2] = ["claude", "codex"];

/// The id of the Codex provider that rune writes into the guest.
const CODEX_PROVIDER: &str = "rune-hub";

/// One harness's route to the hub, from its launch profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Route {
    pub(crate) harness: &'static str,
    pub(crate) base_url: String,
    /// The profile's key name; the VM's key is this name with `_VM_<ID>`.
    pub(crate) key: String,
    pub(crate) model: Option<String>,
}

impl Route {
    pub(crate) fn vm_key(&self, id: &str) -> String {
        format!("{}_VM_{}", self.key, id.to_uppercase())
    }
}

fn config_error(message: String) -> Error {
    Error::new(ErrorKind::Config, message).with_code("vm.profile")
}

/// The route of each harness, from `vm.profiles` and the launch profiles.
pub(crate) fn routes(config: &ResolvedConfig) -> Result<Vec<Route>, Error> {
    HARNESSES
        .iter()
        .map(|harness| {
            let name = config.vm.profiles.get(*harness).ok_or_else(|| {
                config_error(format!(
                    "vm.profiles.{harness} names no launch profile: the key stage needs one per harness"
                ))
            })?;
            let profile = config
                .launch
                .profiles
                .get(*harness)
                .and_then(|profiles| profiles.get(name))
                .ok_or_else(|| {
                    config_error(format!("launch.profiles.{harness}.{name} does not exist"))
                })?;
            route(harness, name, profile, config)
        })
        .collect()
}

fn route(
    harness: &'static str,
    name: &str,
    profile: &LaunchProfile,
    config: &ResolvedConfig,
) -> Result<Route, Error> {
    let family = FAMILIES
        .iter()
        .find(|family| family.tool == harness)
        .ok_or_else(|| config_error(format!("rune knows no hub route for {harness}")))?;
    let base_url = match profile.env.get(family.base_url_key) {
        Some(ProfileEnvValue::Literal(url)) if !url.is_empty() => {
            url.trim_end_matches('/').to_string()
        }
        _ => {
            return Err(config_error(format!(
                "launch.profiles.{harness}.{name} sets no literal {}",
                family.base_url_key
            )));
        }
    };
    let key = family
        .credential_keys
        .iter()
        .find_map(|variable| match profile.env.get(*variable) {
            Some(ProfileEnvValue::FromEnv { from_env }) => Some(from_env.clone()),
            _ => None,
        })
        .ok_or_else(|| {
            config_error(format!(
                "launch.profiles.{harness}.{name} reads no key with from_env ({})",
                family.credential_keys.join(", ")
            ))
        })?;
    let model = profile.model.as_ref().map(|alias| {
        config
            .launch
            .models
            .get(alias)
            .map_or_else(|| alias.clone(), |model| model.id.clone())
    });
    Ok(Route {
        harness,
        base_url,
        key,
        model,
    })
}

/// Read the VM's key of each route through the secret reader, against the
/// configured manifest and profile. The process environment and the env
/// file are never read, so the owner's own key cannot reach a guest.
pub(crate) fn read(
    config: &ResolvedConfig,
    routes: &[Route],
    id: &str,
) -> Result<Vec<String>, Error> {
    let manifest = config.secrets_manifest().ok_or_else(|| {
        config_error(
            "the key stage reads with secretspec: rune's configuration names no secrets manifest"
                .to_string(),
        )
    })?;
    let reader = SecretspecBinary::new(&manifest, "vm up").with_profile(config.secrets_profile());
    routes
        .iter()
        .map(|route| {
            let name = route.vm_key(id);
            reader.get(&name).map(|value| value.trim().to_string()).map_err(|_| {
                Error::new(
                    ErrorKind::Config,
                    format!("{name} is not readable from {}: declare it there and place the VM's key", manifest.display()),
                )
                .with_code("vm.key_missing")
            })
        })
        .collect()
}

/// Ask the hub for its model list with each key. A failure names the stage,
/// the harness and a category, never the hub's answer.
pub(crate) fn check(routes: &[Route], keys: &[String]) -> Result<(), Error> {
    let (roots, _) = root_certs_from(|variable| std::env::var_os(variable));
    for (route, key) in routes.iter().zip(keys) {
        let listed = fetch_model_ids(&route.base_url, Some(key), &roots).map_err(|_| {
            Error::new(
                ErrorKind::Config,
                format!(
                    "keys: the hub refuses the {} key or does not answer",
                    route.harness
                ),
            )
            .with_code("vm.key_refused")
        })?;
        if let Some(model) = &route.model
            && !listed.contains(model)
        {
            return Err(Error::new(
                ErrorKind::Config,
                format!(
                    "keys: the hub lists no {model} to the {} key",
                    route.harness
                ),
            )
            .with_code("vm.key_scope"));
        }
    }
    Ok(())
}

/// Place both keys in the guest with `keys.sh`. `true` when it wrote them,
/// `false` when the guest already held them.
pub(crate) fn place(name: &str, keys: &[String]) -> Result<bool, Error> {
    let mut input = String::new();
    for (harness, key) in HARNESSES.iter().zip(keys) {
        let _ = writeln!(input, "{harness} {key}");
    }
    let output =
        lima::exec(name, template::KEYS, input.as_bytes()).map_err(|error| guest_error(&error))?;
    match String::from_utf8_lossy(&output.stdout).trim() {
        "present" if output.status.success() => Ok(false),
        "wrote" if output.status.success() => Ok(true),
        _ => Err(guest_error("keys.sh did not finish")),
    }
}

fn guest_error(message: &str) -> Error {
    Error::new(ErrorKind::Io, format!("keys: {message}")).with_code("vm.guest")
}

/// The guest's home folder.
fn guest_home(name: &str) -> Result<String, Error> {
    let output =
        lima::exec(name, "printf %s \"$HOME\"", b"").map_err(|error| guest_error(&error))?;
    let home = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if output.status.success() && home.starts_with('/') {
        Ok(home)
    } else {
        Err(guest_error("no home folder from the guest"))
    }
}

/// Write `content` to the guest file `path`, mode 600, only when it
/// differs. The content goes on stdin.
const PUT: &str = r#"set -eu -o pipefail
umask 077
file="$1"
mkdir -p "$(dirname "$file")"
tmp="$(mktemp "$file.XXXXXX")"
cat >"$tmp"
if [[ -f "$file" ]] && cmp -s "$tmp" "$file"; then rm -f "$tmp"; echo present; exit 0; fi
mv -f "$tmp" "$file"
echo wrote"#;

const GET: &str = r#"cat "$1" 2>/dev/null || true"#;

fn get(name: &str, path: &str) -> Result<String, Error> {
    let script = GET.replace("$1", &shell_quote(path));
    let output = lima::exec(name, &script, b"").map_err(|error| guest_error(&error))?;
    Ok(String::from_utf8_lossy(&output.stdout).to_string())
}

fn put(name: &str, path: &str, content: &str) -> Result<bool, Error> {
    let script = PUT.replace("\"$1\"", &shell_quote(path));
    let output =
        lima::exec(name, &script, content.as_bytes()).map_err(|error| guest_error(&error))?;
    match String::from_utf8_lossy(&output.stdout).trim() {
        "present" if output.status.success() => Ok(false),
        "wrote" if output.status.success() => Ok(true),
        _ => Err(guest_error(&format!("cannot write {path}"))),
    }
}

fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// Point both harnesses at the hub and at the key link. `true` when a file
/// changed. Every other setting in both files stays.
pub(crate) fn settings(name: &str, routes: &[Route]) -> Result<bool, Error> {
    let home = guest_home(name)?;
    let link = format!("{home}/.config/agent/keys");
    let mut changed = false;
    for route in routes {
        match route.harness {
            "claude" => {
                let path = format!("{home}/.claude/settings.json");
                let merged = claude_settings(&get(name, &path)?, &route.base_url, &link)?;
                changed |= put(name, &path, &merged)?;
            }
            "codex" => {
                let path = format!("{home}/.codex/config.toml");
                let merged = codex_config(&get(name, &path)?, &route.base_url, &link)?;
                changed |= put(name, &path, &merged)?;
            }
            _ => {}
        }
    }
    Ok(changed)
}

/// Claude Code's settings with the hub address and a key helper that reads
/// the key link. Every other key stays.
pub(crate) fn claude_settings(current: &str, hub: &str, link: &str) -> Result<String, Error> {
    let mut settings: Json = if current.trim().is_empty() {
        serde_json::json!({})
    } else {
        serde_json::from_str(current)
            .map_err(|_| guest_error("the guest's Claude Code settings are not JSON"))?
    };
    let object = settings
        .as_object_mut()
        .ok_or_else(|| guest_error("the guest's Claude Code settings are not an object"))?;
    object.insert(
        "apiKeyHelper".to_string(),
        Json::String(format!(
            "cat {}",
            shell_quote(&format!("{link}/claude.key"))
        )),
    );
    let env = object.entry("env").or_insert_with(|| serde_json::json!({}));
    if let Some(env) = env.as_object_mut() {
        env.insert(
            "ANTHROPIC_BASE_URL".to_string(),
            Json::String(hub.to_string()),
        );
    }
    serde_json::to_string_pretty(&settings)
        .map(|text| text + "\n")
        .map_err(|error| guest_error(&error.to_string()))
}

/// Codex's config with the hub as its provider and an auth command that
/// reads the key link. Every other table stays.
pub(crate) fn codex_config(current: &str, base_url: &str, link: &str) -> Result<String, Error> {
    let mut config: toml::Table = if current.trim().is_empty() {
        toml::Table::new()
    } else {
        current
            .parse()
            .map_err(|_| guest_error("the guest's Codex config is not TOML"))?
    };
    config.insert("model_provider".into(), CODEX_PROVIDER.into());
    let mut auth = toml::Table::new();
    auth.insert("command".into(), "cat".into());
    auth.insert(
        "args".into(),
        toml::Value::Array(vec![format!("{link}/codex.key").into()]),
    );
    let mut provider = toml::Table::new();
    provider.insert("name".into(), "rune hub".into());
    provider.insert("base_url".into(), base_url.into());
    provider.insert("wire_api".into(), "responses".into());
    provider.insert("requires_openai_auth".into(), false.into());
    provider.insert("supports_websockets".into(), true.into());
    provider.insert("auth".into(), toml::Value::Table(auth));
    let providers = config
        .entry("model_providers")
        .or_insert_with(|| toml::Value::Table(toml::Table::new()));
    if let Some(providers) = providers.as_table_mut() {
        providers.insert(CODEX_PROVIDER.into(), toml::Value::Table(provider));
    }
    toml::to_string(&config).map_err(|error| guest_error(&error.to_string()))
}

/// Whether both harness settings already hold what the key stage writes:
/// merging the expected values into each file changes nothing. The keys
/// stage is done only when they do.
pub(crate) fn settings_in_place(name: &str, routes: &[Route]) -> Result<bool, Error> {
    let home = guest_home(name)?;
    let link = format!("{home}/.config/agent/keys");
    for route in routes {
        let in_place = match route.harness {
            "claude" => {
                let current = get(name, &format!("{home}/.claude/settings.json"))?;
                claude_settings(&current, &route.base_url, &link)
                    .is_ok_and(|merged| merged == current)
            }
            "codex" => {
                let current = get(name, &format!("{home}/.codex/config.toml"))?;
                codex_config(&current, &route.base_url, &link).is_ok_and(|merged| merged == current)
            }
            _ => true,
        };
        if !in_place {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Ask the hub from inside the guest with each key file, and look for the
/// profile's model in its list. The key goes from its file into curl's
/// header on a pipe; the answer is a model list and never printed.
const GUEST_ANSWER: &str = r#"set -eu -o pipefail
while read -r role url model; do
    body="$({ printf 'Authorization: Bearer '; cat "$HOME/.config/agent/keys/$role.key" 2>/dev/null; printf '\n'; } \
        | curl -fsS --max-time 20 -H @- "$url/v1/models" 2>/dev/null)" || { echo "$role=refused"; continue; }
    if [[ -z "$model" ]] || jq -e --arg m "$model" 'any(.data[]?; .id == $m)' <<<"$body" >/dev/null 2>&1; then
        echo "$role=listed"
    else
        echo "$role=missing"
    fi
done"#;

/// `true` when the hub lists each profile's model to its key file, asked
/// from inside the guest.
pub(crate) fn guest_answers(name: &str, routes: &[Route]) -> Result<bool, Error> {
    let mut input = String::new();
    for route in routes {
        let url = route.base_url.trim_end_matches("/v1");
        let _ = writeln!(
            input,
            "{} {url} {}",
            route.harness,
            route.model.as_deref().unwrap_or_default()
        );
    }
    let output =
        lima::exec(name, GUEST_ANSWER, input.as_bytes()).map_err(|error| guest_error(&error))?;
    let text = String::from_utf8_lossy(&output.stdout);
    Ok(routes.iter().all(|route| {
        text.lines()
            .any(|line| line == format!("{}=listed", route.harness))
    }))
}
