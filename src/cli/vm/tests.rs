use std::collections::BTreeMap;

use serde_yaml::Value;

use super::keys;
use super::template::{self, Values};

fn values() -> Values {
    let mut params = template::pins();
    params.insert("runeVmId".into(), "0a1b2c3d".into());
    params.insert("runeLabel".into(), "agent-linux on a host".into());
    params.insert("runeHub".into(), "100.64.0.7:443".into());
    Values {
        params,
        port: 43_780,
    }
}

#[test]
fn the_rendered_template_keeps_the_host_away() {
    let rendered = template::render(&values()).unwrap();
    assert_eq!(rendered["mounts"], Value::Sequence(Vec::new()));
    assert_eq!(rendered["networkOpts"]["hostLoopback"], Value::Bool(false));
    assert_eq!(rendered["vmType"], Value::String("vz".into()));
    let forwards = rendered["portForwards"].as_sequence().unwrap();
    assert_eq!(forwards[0]["hostIP"], Value::String("127.0.0.1".into()));
    assert_eq!(forwards[0]["hostPort"].as_u64(), Some(43_780));
    assert!(
        forwards[1..]
            .iter()
            .all(|rule| rule["ignore"] == Value::Bool(true))
    );
    for image in rendered["images"].as_sequence().unwrap() {
        assert!(image["digest"].as_str().unwrap().starts_with("sha256:"));
    }
}

#[test]
fn the_guest_scripts_fill_the_template_in_order() {
    let rendered = template::render(&values()).unwrap();
    let provision = rendered["provision"].as_sequence().unwrap();
    assert_eq!(provision[0]["mode"], Value::String("boot".into()));
    assert_eq!(
        provision[0]["script"],
        Value::String(template::GUARD.into())
    );
    assert_eq!(
        provision[1]["script"],
        Value::String(template::SYSTEM.into())
    );
    assert_eq!(provision[2]["script"], Value::String(template::USER.into()));
    assert_eq!(
        rendered["probes"][0]["script"],
        Value::String(template::READY.into())
    );
}

#[test]
fn a_rendered_instance_has_no_difference() {
    let rendered = template::render(&values()).unwrap();
    assert_eq!(
        template::differences(&rendered).unwrap(),
        Vec::<String>::new()
    );
    let own = template::values_of(&rendered).unwrap();
    assert_eq!(own.port, 43_780);
    assert_eq!(template::render(&own).unwrap(), rendered);
}

#[test]
fn a_mount_or_a_forward_is_a_difference() {
    let mut rendered = template::render(&values()).unwrap();
    rendered["mounts"] = serde_yaml::from_str("[{location: '~', writable: true}]").unwrap();
    rendered["portForwards"][1]["ignore"] = Value::Bool(false);
    assert_eq!(
        template::differences(&rendered).unwrap(),
        vec!["mounts".to_string(), "portForwards".to_string()]
    );
}

#[test]
fn an_extra_param_is_a_difference() {
    let mut rendered = template::render(&values()).unwrap();
    rendered["param"]["extra"] = Value::String("1".into());
    assert!(template::differences(&rendered).is_err());
}

#[test]
fn a_changed_param_changes_the_digest() {
    let rendered = template::render(&values()).unwrap();
    let mut other = values();
    other.params.insert("runeHub".into(), "10.0.0.1:443".into());
    let changed = template::render(&other).unwrap();
    assert_ne!(template::digest(&rendered), template::digest(&changed));
    assert_eq!(
        template::digest(&rendered),
        template::digest(&rendered.clone())
    );
}

#[test]
fn a_host_wide_file_that_sets_any_key_is_named() {
    let file: Value = serde_yaml::from_str("mounts: [{location: '~'}]\ncpus: 8\n").unwrap();
    assert_eq!(
        template::overridden(&file),
        vec!["cpus".to_string(), "mounts".to_string()]
    );
    let empty: Value = serde_yaml::from_str("{}").unwrap();
    assert_eq!(template::overridden(&empty), Vec::<String>::new());
}

#[test]
fn a_key_the_template_lacks_is_a_difference() {
    let mut rendered = template::render(&values()).unwrap();
    rendered["plain"] = Value::Bool(true);
    rendered["ssh"]["forwardAgent"] = Value::Bool(true);
    assert_eq!(
        template::differences(&rendered).unwrap(),
        vec!["plain".to_string(), "ssh".to_string()]
    );
}

#[test]
fn a_param_that_could_reach_a_shell_line_is_refused() {
    for (name, value) in [
        ("runeHub", "1.2.3.4:443'; reboot; '"),
        ("runeHub", "example.com:443"),
        ("runeLabel", "a\"b"),
        ("runeVmId", "0a1b2c3"),
        ("runeReceiverUrl", "http://a b"),
        ("runeClaudeSha256Arm64", "zz"),
        ("runeResolver", "192.168.5.2 1.1.1.1"),
    ] {
        let mut bad = values();
        bad.params.insert(name.into(), value.into());
        assert!(template::render(&bad).is_err(), "{name}={value}");
    }
    let mut good = values();
    good.params
        .insert("runeHub".into(), "100.64.0.7:443 [fd7a::1]:443".into());
    good.params
        .insert("runeReceiverUrl".into(), "http://100.64.0.9:4318".into());
    assert!(template::render(&good).is_ok());
}

#[test]
fn only_a_pairing_link_leaves_the_guest_on_the_hosts_forward() {
    let output = "\u{2588}\u{2588} QR \u{2588}\u{2588}\nhttp://192.168.5.15:43773/pair#token=ab12\nApp link: t3code://pair?pairingUrl=x\nToken: ab12\nkey sk-secret-value\n";
    assert_eq!(
        super::pairing_links(output, 43_790),
        vec!["http://127.0.0.1:43790/pair#token=ab12".to_string()]
    );
    assert_eq!(
        super::pairing_links("no link here", 43_790),
        Vec::<String>::new()
    );
}

#[test]
fn every_pin_names_a_template_param() {
    let names = template::param_names();
    let pins: BTreeMap<String, String> = template::pins();
    assert!(!pins.is_empty());
    for name in pins.keys() {
        assert!(names.contains(name), "{name} is no template param");
    }
}

#[test]
fn claude_settings_keep_other_keys_and_hold_no_key() {
    let merged = keys::claude_settings(
        r#"{"theme":"dark","env":{"OTEL_LOGS_EXPORTER":"otlp"}}"#,
        "https://hub.example",
        "/home/agent.guest/.config/agent/keys",
    )
    .unwrap();
    let value: serde_json::Value = serde_json::from_str(&merged).unwrap();
    assert_eq!(value["theme"], "dark");
    assert_eq!(value["env"]["OTEL_LOGS_EXPORTER"], "otlp");
    assert_eq!(value["env"]["ANTHROPIC_BASE_URL"], "https://hub.example");
    assert_eq!(
        value["apiKeyHelper"],
        "cat '/home/agent.guest/.config/agent/keys/claude.key'"
    );
    let again = keys::claude_settings(
        &merged,
        "https://hub.example",
        "/home/agent.guest/.config/agent/keys",
    )
    .unwrap();
    assert_eq!(merged, again);
}

#[test]
fn codex_config_keeps_other_tables() {
    let merged = keys::codex_config(
        "model = \"gpt\"\n[profiles.fast]\nmodel = \"mini\"\n",
        "https://hub.example/v1",
        "/home/agent.guest/.config/agent/keys",
    )
    .unwrap();
    let value: toml::Table = merged.parse().unwrap();
    assert_eq!(value["model"].as_str(), Some("gpt"));
    assert_eq!(value["profiles"]["fast"]["model"].as_str(), Some("mini"));
    assert_eq!(value["model_provider"].as_str(), Some("rune-hub"));
    let provider = &value["model_providers"]["rune-hub"];
    assert_eq!(
        provider["base_url"].as_str(),
        Some("https://hub.example/v1")
    );
    assert_eq!(provider["auth"]["command"].as_str(), Some("cat"));
    let again = keys::codex_config(
        &merged,
        "https://hub.example/v1",
        "/home/agent.guest/.config/agent/keys",
    )
    .unwrap();
    assert_eq!(merged, again);
}

#[test]
fn a_literal_address_resolves_to_itself() {
    assert_eq!(
        super::addresses("http://127.0.0.1:8317").unwrap(),
        vec!["127.0.0.1:8317".to_string()]
    );
    assert_eq!(
        super::addresses("https://[::1]/v1").unwrap(),
        vec!["[::1]:443".to_string()]
    );
}

#[test]
fn a_vm_name_is_lower_case_words() {
    assert!(super::valid_name("agent-linux").is_ok());
    assert!(super::valid_name("Agent").is_err());
    assert!(super::valid_name("a b").is_err());
    assert!(super::valid_name("").is_err());
    assert!(super::valid_name(&"a".repeat(31)).is_err());
}
