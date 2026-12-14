//! Where the gateway sends model requests, read as Codex reads it: the
//! `model_provider` of `$CODEX_HOME/config.toml`, its `base_url`, and the key
//! in the variable its `env_key` names. `-c name=value` options override the
//! file, as they do for Codex (Minarbot's metering points `base_url` at its
//! meter this way).

use super::super::Args;

/// Provider address and key.
pub(super) struct Provider {
    pub url: String,
    pub key: String,
}

fn value(raw: &str) -> Option<String> {
    let document = toml_edit::Document::parse(format!("v = {raw}")).ok()?;
    document.get("v")?.as_str().map(str::to_owned)
}

/// `-c name=value` options in order.
fn overrides(args: &Args) -> Vec<(String, String)> {
    args.0
        .windows(2)
        .filter(|pair| pair[0] == "-c" || pair[0] == "--config")
        .filter_map(|pair| {
            let (name, raw) = pair[1].split_once('=')?;
            Some((name.trim().to_owned(), value(raw.trim())?))
        })
        .collect()
}

pub(super) fn resolve(args: &Args) -> Provider {
    let home = std::env::var("CODEX_HOME").unwrap_or_default();
    let text = std::fs::read_to_string(std::path::Path::new(&home).join("config.toml"))
        .unwrap_or_default();
    let config = toml_edit::Document::parse(text).ok();
    let overrides = overrides(args);
    let overridden = |name: &str| {
        overrides
            .iter()
            .rev()
            .find(|(key, _)| key == name)
            .map(|(_, v)| v.clone())
    };
    let provider = overridden("model_provider").or_else(|| {
        config
            .as_ref()?
            .get("model_provider")?
            .as_str()
            .map(str::to_owned)
    });
    let field = |name: &str| {
        let provider = provider.as_deref()?;
        overridden(&format!("model_providers.{provider}.{name}")).or_else(|| {
            config
                .as_ref()?
                .get("model_providers")?
                .get(provider)?
                .get(name)?
                .as_str()
                .map(str::to_owned)
        })
    };
    Provider {
        url: field("base_url").unwrap_or_default(),
        key: field("env_key")
            .and_then(|name| std::env::var(name).ok())
            .unwrap_or_default(),
    }
}
