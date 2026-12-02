//! The embedded Lima template, the guest scripts and the pins, and the
//! comparison of an instance's configuration with the template rendered
//! with that instance's own values.

use std::collections::{BTreeMap, BTreeSet};

use serde_yaml::{Mapping, Value};
use sha2::{Digest, Sha256};

const LIMA_TEMPLATE: &str = include_str!("../../../templates/vm/lima/agent-linux.yaml");
const PINS: &str = include_str!("../../../templates/vm/pins.yaml");
pub(crate) const GUARD: &str = include_str!("../../../templates/vm/guest/guard.sh");
pub(crate) const SYSTEM: &str = include_str!("../../../templates/vm/guest/system.sh");
pub(crate) const USER: &str = include_str!("../../../templates/vm/guest/user.sh");
pub(crate) const READY: &str = include_str!("../../../templates/vm/guest/ready.sh");
pub(crate) const KEYS: &str = include_str!("../../../templates/vm/guest/keys.sh");

/// The guest port of the T3 Code server, which the template forwards.
pub(crate) const GUEST_PORT: u16 = 43_773;

/// The instance values the template takes: the template's params, each a
/// string, and the host port of the T3 Code forward.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Values {
    pub(crate) params: BTreeMap<String, String>,
    pub(crate) port: u16,
}

/// The pins that a new instance takes, read from the embedded pins file.
pub(crate) fn pins() -> BTreeMap<String, String> {
    serde_yaml::from_str(PINS).unwrap_or_default()
}

/// The template's params with their defaults.
fn template() -> Result<Mapping, String> {
    match serde_yaml::from_str::<Value>(LIMA_TEMPLATE) {
        Ok(Value::Mapping(mapping)) => Ok(mapping),
        _ => Err("the embedded Lima template is not a YAML mapping".to_string()),
    }
}

/// The template's param names in order.
#[cfg(test)]
pub(crate) fn param_names() -> Vec<String> {
    template()
        .ok()
        .and_then(|mapping| mapping.get("param").cloned())
        .and_then(|param| match param {
            Value::Mapping(params) => Some(
                params
                    .keys()
                    .filter_map(|key| key.as_str().map(str::to_string))
                    .collect(),
            ),
            _ => None,
        })
        .unwrap_or_default()
}

/// Whether `value` is a valid value of the param `name`. The guest scripts
/// put params into root's firewall and shell lines, so each takes only the
/// characters its kind needs.
pub(crate) fn valid_param(name: &str, value: &str) -> bool {
    let hex = |text: &str, length: usize| {
        text.len() == length && text.chars().all(|c| c.is_ascii_hexdigit())
    };
    match name {
        "runeVmId" => hex(value, 8),
        "runeLabel" => {
            value.len() <= 80
                && value
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '.' | '_' | '-'))
        }
        "runeHub" | "runeReceiver" => value
            .split(' ')
            .filter(|item| !item.is_empty())
            .all(endpoint),
        "runeResolver" | "runeManager" => value.parse::<std::net::Ipv4Addr>().is_ok(),
        "runeReceiverUrl" => {
            value.is_empty()
                || ((value.starts_with("http://") || value.starts_with("https://"))
                    && value
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || ":/.[]_-".contains(c)))
        }
        "runeAptSnapshot" => {
            value.is_empty()
                || (value.len() == 16
                    && value.ends_with('Z')
                    && value.chars().nth(8) == Some('T')
                    && value
                        .chars()
                        .enumerate()
                        .all(|(index, c)| matches!(index, 8 | 15) || c.is_ascii_digit()))
        }
        _ if name.ends_with("Version") => {
            value.starts_with(|c: char| c.is_ascii_digit())
                && value
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+'))
        }
        _ if name.contains("Sha256") => hex(value, 64),
        _ => false,
    }
}

/// `address:port`, IPv6 in brackets.
fn endpoint(item: &str) -> bool {
    let Some((address, port)) = item.rsplit_once(':') else {
        return false;
    };
    let address_ok = match address.strip_prefix('[').and_then(|a| a.strip_suffix(']')) {
        Some(v6) => v6.parse::<std::net::Ipv6Addr>().is_ok(),
        None => address.parse::<std::net::Ipv4Addr>().is_ok(),
    };
    address_ok && port.parse::<u16>().is_ok_and(|port| port > 0)
}

/// The template filled with the guest scripts, the params and the port. A
/// param that the template does not name, or a value that its kind does not
/// allow, is an error, so such an instance never matches.
pub(crate) fn render(values: &Values) -> Result<Value, String> {
    let mut mapping = template()?;
    let mut params = match mapping.get("param") {
        Some(Value::Mapping(params)) => params.clone(),
        _ => return Err("the embedded Lima template has no params".to_string()),
    };
    for (name, value) in &values.params {
        let key = Value::String(name.clone());
        if !params.contains_key(&key) {
            return Err(format!("the template has no param {name}"));
        }
        if !valid_param(name, value) {
            return Err(format!(
                "the param {name} holds a value that it does not allow"
            ));
        }
        params.insert(key, Value::String(value.clone()));
    }
    mapping.insert("param".into(), Value::Mapping(params));
    fill_scripts(&mut mapping, "provision", &[GUARD, SYSTEM, USER])?;
    fill_scripts(&mut mapping, "probes", &[READY])?;
    let forwards = mapping
        .get_mut("portForwards")
        .and_then(Value::as_sequence_mut)
        .and_then(|forwards| forwards.first_mut())
        .and_then(Value::as_mapping_mut)
        .ok_or("the embedded Lima template has no T3 Code forward")?;
    forwards.insert("hostPort".into(), Value::Number(values.port.into()));
    Ok(Value::Mapping(mapping))
}

fn fill_scripts(mapping: &mut Mapping, key: &str, scripts: &[&str]) -> Result<(), String> {
    let entries = mapping
        .get_mut(key)
        .and_then(Value::as_sequence_mut)
        .filter(|entries| entries.len() == scripts.len())
        .ok_or_else(|| format!("the embedded Lima template has no {key} entries to fill"))?;
    for (entry, script) in entries.iter_mut().zip(scripts) {
        let entry = entry
            .as_mapping_mut()
            .ok_or_else(|| format!("a {key} entry of the embedded template is not a mapping"))?;
        entry.insert("script".into(), Value::String((*script).to_string()));
    }
    Ok(())
}

/// The instance values that a configuration holds: its params as strings
/// and the host port of its first forward.
pub(crate) fn values_of(config: &Value) -> Option<Values> {
    let params = config
        .get("param")?
        .as_mapping()?
        .iter()
        .map(|(key, value)| {
            let value = match value {
                Value::String(text) => text.clone(),
                Value::Number(number) => number.to_string(),
                Value::Bool(flag) => flag.to_string(),
                _ => String::new(),
            };
            key.as_str().map(|key| (key.to_string(), value))
        })
        .collect::<Option<BTreeMap<_, _>>>()?;
    let port = config
        .get("portForwards")?
        .as_sequence()?
        .first()?
        .get("hostPort")?
        .as_u64()
        .and_then(|port| u16::try_from(port).ok())?;
    Some(Values { params, port })
}

fn top_keys(config: &Value) -> BTreeSet<String> {
    config.as_mapping().map_or_else(BTreeSet::new, |mapping| {
        mapping
            .keys()
            .filter_map(|key| key.as_str().map(str::to_string))
            .collect()
    })
}

/// The top-level keys whose values differ between an instance's whole
/// configuration and the template rendered with its own values: a key the
/// template lacks, such as `ssh` or `plain`, is a difference too.
pub(crate) fn differences(config: &Value) -> Result<Vec<String>, String> {
    let values = values_of(config).ok_or("the instance has no params or no T3 Code forward")?;
    let expected = render(&values)?;
    let keys: BTreeSet<String> = top_keys(&expected)
        .union(&top_keys(config))
        .cloned()
        .collect();
    Ok(keys
        .into_iter()
        .filter(|key| expected.get(key.as_str()) != config.get(key.as_str()))
        .collect())
}

/// The digest of a whole configuration: what `created` and `prepared`
/// record.
pub(crate) fn digest(config: &Value) -> String {
    let text = serde_yaml::to_string(config).unwrap_or_default();
    format!("{:x}", Sha256::digest(text.as_bytes()))
}

/// The keys that a host-wide file of the VM tool sets. Lima merges such a
/// file into every instance at each start, so any key is refused.
pub(crate) fn overridden(config: &Value) -> Vec<String> {
    top_keys(config)
        .into_iter()
        .filter(|key| {
            config
                .get(key.as_str())
                .is_some_and(|value| !value.is_null())
        })
        .collect()
}
