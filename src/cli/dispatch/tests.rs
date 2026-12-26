use super::*;

#[test]
fn rune_root_uses_nearest_ancestor_with_module_yaml() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("root");
    let child = root.join("a/b");
    std::fs::create_dir_all(&child).expect("create child");
    std::fs::write(root.join("module.yaml"), "name: test\n").expect("module");

    assert_eq!(rune_root_from(&child).expect("root"), root);
}

#[cfg(unix)]
#[test]
fn studio_resolution_requires_the_managed_launcher_even_outside_path() {
    let dir = tempfile::tempdir().unwrap();
    let home = rune::folders::canonicalize(dir.path()).unwrap();
    let link = home.join(".local/bin/rune-studio");
    let store = home.join(".local/share/markdown-studio/rune");
    std::fs::create_dir_all(link.parent().unwrap()).unwrap();
    let target = store.join("b".repeat(64)).join("rune-studio");
    std::fs::create_dir_all(target.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&target, &link).unwrap();
    assert!(installed_studio(&home).is_none());
    std::fs::write(&target, "studio").unwrap();
    assert_eq!(installed_studio(&home), Some(target.clone()));
    let other = home.join("other");
    std::fs::rename(&target, &other).unwrap();
    std::os::unix::fs::symlink(&other, &target).unwrap();
    assert!(installed_studio(&home).is_none());
}

#[test]
fn resolve_external_prefers_root_commands_then_extensions() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("root");
    let extension = dir.path().join("extension");
    std::fs::create_dir_all(root.join("commands")).expect("root commands");
    std::fs::create_dir_all(&extension).expect("extension");
    let root_command = root.join("commands/rune-hello");
    let extension_command = extension.join("rune-hello");
    std::fs::write(&root_command, "#!/usr/bin/env bash\n").expect("root script");
    std::fs::write(&extension_command, "#!/usr/bin/env bash\n").expect("extension script");

    assert_eq!(
        resolve_external("rune-hello", &root, &[extension]),
        Some(root_command)
    );
}

#[test]
fn rune_env_includes_canonical_root_name() {
    let root = Path::new("/tmp/rune-root");
    let config = ontology::ResolvedConfig::default();
    let environment = rune_env(root, &config);
    assert!(environment.contains(&(OsString::from("RUNE_ROOT"), root.as_os_str().to_os_string())));
    assert_eq!(environment.len(), 2);
}
