use rune::ontology;
use std::env;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command as ProcessCommand;

pub fn external(args: &[OsString]) -> Result<i32, String> {
    external_with_context(
        args,
        &env::current_dir().map_err(|error| error.to_string())?,
    )
}

fn external_with_context(args: &[OsString], cwd: &Path) -> Result<i32, String> {
    let Some(verb) = args.first() else {
        eprintln!("error: missing external command");
        return Ok(2);
    };
    let Some(verb_text) = verb.to_str() else {
        eprintln!("error: external command is not valid UTF-8");
        return Ok(2);
    };
    if verb_text.contains(['/', '\\']) {
        eprintln!(
            "error: invalid command 'rune {verb_text}': name must not contain path separators"
        );
        return Ok(2);
    }
    let root = rune_root_from(cwd)?;
    let config = ontology::load().map_err(|error| error.to_string())?;
    let command_name = format!("rune-{verb_text}");

    let Some(executable) = resolve_external(&command_name, &root, &config.extensions) else {
        if verb_text == "studio" {
            return Err(
                "Install the Mac app or a Studio package, then run rune install --studio-only."
                    .into(),
            );
        }
        eprintln!("error: unknown command 'rune {verb_text}' (no rune-{verb_text} script found)");
        return Ok(2);
    };

    let env = rune_env(&root, &config);
    let mut command = ProcessCommand::new(executable);
    command.args(&args[1..]);
    apply_env(&mut command, &env);

    let status = command
        .status()
        .map_err(|error| format!("cannot run rune {verb_text}: {error}"))?;
    Ok(status.code().unwrap_or(1))
}

pub(crate) fn rune_root_from(cwd: &Path) -> Result<PathBuf, String> {
    let absolute = absolutize(cwd)?;
    for candidate in absolute.ancestors() {
        if candidate.join("module.yaml").is_file() {
            return Ok(candidate.to_path_buf());
        }
    }
    Ok(absolute)
}

fn absolutize(path: &Path) -> Result<PathBuf, String> {
    if path.is_absolute() {
        return Ok(path.to_path_buf());
    }
    env::current_dir()
        .map(|cwd| cwd.join(path))
        .map_err(|error| error.to_string())
}

pub(crate) fn resolve_external(
    command_name: &str,
    root: &Path,
    extensions: &[PathBuf],
) -> Option<PathBuf> {
    if command_name == "rune-studio"
        && let Some(home) = rune::folders::home_dir()
        && let Some(studio) = installed_studio(&home)
    {
        return Some(studio);
    }
    let local = root.join("commands").join(command_name);
    if local.is_file() {
        return Some(local);
    }
    for extension in extensions {
        let candidate = extension.join(command_name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    resolve_on_path(command_name)
}

fn installed_studio(home: &Path) -> Option<PathBuf> {
    let home = rune::folders::canonicalize(home).ok()?;
    let link = home.join(".local/bin/rune-studio");
    let target = link.read_link().ok()?;
    let parent = target.parent()?;
    let id = parent.file_name()?.to_str()?;
    (id.len() == 64
        && id.bytes().all(|b| b.is_ascii_hexdigit())
        && parent.parent()? == home.join(".local/share/markdown-studio/rune")
        && target.file_name()? == "rune-studio"
        && target.is_file()
        && rune::folders::canonicalize(&target).ok()? == target)
        .then_some(target)
}

fn resolve_on_path(command_name: &str) -> Option<PathBuf> {
    let path = env::var_os("PATH")?;
    env::split_paths(&path)
        .map(|dir| dir.join(command_name))
        .find(|candidate| candidate.is_file())
}

pub(crate) fn rune_env(
    root: &Path,
    config: &ontology::ResolvedConfig,
) -> Vec<(OsString, OsString)> {
    let mut env = vec![
        (OsString::from("RUNE_ROOT"), root.as_os_str().to_os_string()),
        (OsString::from("CI"), OsString::from("1")),
    ];
    env.extend(
        ontology::env_vars(config)
            .into_iter()
            .map(|(key, value)| (OsString::from(key), OsString::from(value))),
    );
    env
}

pub(crate) fn apply_env(command: &mut ProcessCommand, env: &[(OsString, OsString)]) {
    for (key, value) in env {
        command.env(key, value);
    }
}

#[cfg(test)]
mod tests;
