//! Launching engines installed through mise shims.

use std::{
    collections::HashMap,
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};

pub(in crate::harness) fn mise_shim(path: &Path) -> bool {
    if std::fs::canonicalize(path)
        .ok()
        .is_some_and(|target| target.file_name().is_some_and(|name| name == "mise"))
    {
        return true;
    }
    // ponytail: Match shell wrappers' direct mise calls. Add explicit config for indirect wrappers if needed.
    let mut prefix = Vec::new();
    path.is_file()
        && File::open(path)
            .and_then(|file| file.take(8192).read_to_end(&mut prefix))
            .is_ok()
        && prefix.starts_with(b"#!")
        && String::from_utf8_lossy(&prefix)
            .lines()
            .filter(|line| !line.trim_start().starts_with('#'))
            .flat_map(|line| line.split(';'))
            .any(|command| {
                let mut words = command.split_ascii_whitespace();
                matches!(
                    (words.next(), words.next(), words.next()),
                    (Some("mise"), Some("x" | "exec"), _)
                        | (Some("exec"), Some("mise"), Some("x" | "exec"))
                )
            })
}

const MISE_DIRS: [(&str, &str, &str); 3] = [
    ("MISE_CONFIG_DIR", "XDG_CONFIG_HOME", ".config"),
    ("MISE_DATA_DIR", "XDG_DATA_HOME", ".local/share"),
    ("MISE_CACHE_DIR", "XDG_CACHE_HOME", ".cache"),
];

pub(in crate::harness) fn configure_mise(env: &mut HashMap<String, String>) {
    let home = std::env::home_dir().filter(|path| path.is_absolute());
    let absolute = |key| {
        std::env::var_os(key)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    };
    for (key, xdg, default) in MISE_DIRS {
        let path = absolute(key).or_else(|| {
            absolute(xdg)
                .or_else(|| home.as_ref().map(|home| home.join(default)))
                .map(|base| base.join("mise"))
        });
        if let Some(path) = path.and_then(|path| path.into_os_string().into_string().ok()) {
            env.insert(key.into(), path);
        }
    }
    // A login PATH can list mise's own install and shim dirs after the shim's dir; then `mise x`
    // resolves the tool back to the shim and loops. Let `mise x` supply tool paths instead.
    if let (Some(data), Some(path)) = (env.get("MISE_DATA_DIR").cloned(), env.get("PATH").cloned())
    {
        let data = Path::new(&data);
        let kept = path
            .split(':')
            .filter(|entry| !Path::new(entry).starts_with(data))
            .collect::<Vec<_>>()
            .join(":");
        env.insert("PATH".into(), kept);
    }
    // mise records trust for every new HOME in its state dir, so keep state in the isolated home
    // and trust only the owner's mise config.
    if let Some(home) = env.get("HOME").cloned() {
        env.insert("MISE_STATE_DIR".into(), format!("{home}/.local/state/mise"));
    }
    if let Some(config) = env.get("MISE_CONFIG_DIR").cloned() {
        env.insert("MISE_TRUSTED_CONFIG_PATHS".into(), config);
    }
    // Keep config-sourced env and hooks out of harness launches.
    for key in ["MISE_NO_ENV", "MISE_NO_HOOKS"] {
        env.insert(key.into(), "1".into());
    }
}
