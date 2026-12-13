use super::Result;
use std::{
    collections::BTreeSet,
    env, fs, io,
    path::{Path, PathBuf},
};

const PLUGINS: &str = include_str!("../../../../desktop/tauri/appimage-gstreamer.txt");

pub(super) fn packages() -> Result<BTreeSet<&'static str>> {
    Ok(parse_plugins(PLUGINS)?
        .into_iter()
        .map(|group| group.package)
        .collect())
}

pub(super) fn stage() -> Result<tempfile::TempDir> {
    let source = env::var_os("GSTREAMER_PLUGINS_DIR")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let multiarch = PathBuf::from(format!(
                "/usr/lib/{}-linux-gnu/gstreamer-1.0",
                env::consts::ARCH
            ));
            if multiarch.is_dir() {
                multiarch
            } else {
                PathBuf::from("/usr/lib/gstreamer-1.0")
            }
        });
    let staged = tempfile::Builder::new()
        .prefix("minarbot-appimage-gstreamer-")
        .tempdir()?;
    copy_plugins(PLUGINS, &source, staged.path())?;
    Ok(staged)
}

struct PluginGroup<'a> {
    package: &'a str,
    alternatives: Vec<Vec<&'a str>>,
}

fn parse_plugins(list: &str) -> Result<Vec<PluginGroup<'_>>> {
    let mut groups = Vec::new();
    let mut names = BTreeSet::new();
    for (index, line) in list.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let invalid = || format!("Invalid AppImage plugin list at line {}.", index + 1);
        let (entry, reason) = line.split_once('#').ok_or_else(invalid)?;
        let mut fields = entry.split_whitespace();
        let package = fields.next().ok_or_else(invalid)?;
        let files = fields.next().ok_or_else(invalid)?;
        if fields.next().is_some() || reason.trim().is_empty() {
            return Err(invalid().into());
        }
        let mut alternatives = Vec::new();
        for variant in files.split('|') {
            let mut required = Vec::new();
            for file in variant.split('+') {
                let name = file
                    .strip_prefix("libgst")
                    .and_then(|name| name.strip_suffix(".so"))
                    .ok_or_else(invalid)?;
                if name.is_empty()
                    || !name
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
                    || !names.insert(file)
                {
                    return Err(invalid().into());
                }
                required.push(file);
            }
            alternatives.push(required);
        }
        groups.push(PluginGroup {
            package,
            alternatives,
        });
    }
    if groups.is_empty() {
        return Err("The AppImage plugin list is empty.".into());
    }
    Ok(groups)
}

fn copy_plugins(list: &str, source: &Path, destination: &Path) -> Result<()> {
    for group in parse_plugins(list)? {
        let selected = group
            .alternatives
            .iter()
            .find(|files| files.iter().all(|name| source.join(name).is_file()));
        let Some(files) = selected else {
            let names = group
                .alternatives
                .iter()
                .map(|files| files.join(" and "))
                .collect::<Vec<_>>();
            return Err(format!(
                "Missing GStreamer plugin {} in {}. Install {}.",
                names.join(" or "),
                source.display(),
                group.package,
            )
            .into());
        };
        for name in files {
            fs::copy(source.join(name), destination.join(name)).map_err(|error| {
                io::Error::new(
                    error.kind(),
                    format!(
                        "Could not stage GStreamer plugin {name} from {} ({}): {error}",
                        source.display(),
                        group.package,
                    ),
                )
            })?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stages_only_listed_plugins_and_accepts_the_split_video_converter() -> Result<()> {
        let host = tempfile::tempdir()?;
        let staged = tempfile::tempdir()?;
        let list = "\
            # The extra host codec must stay out.\n\
            gstreamer1.0-plugins-base libgstvideoconvertscale.so|libgstvideoconvert.so+libgstvideoscale.so # Video scaling and conversion\n\
            libgstreamer1.0-0 libgstcoreelements.so # Core elements\n";
        for file in [
            "libgstvideoconvert.so",
            "libgstvideoscale.so",
            "libgstcoreelements.so",
            "libgstextra.so",
        ] {
            fs::write(host.path().join(file), file)?;
        }
        copy_plugins(list, host.path(), staged.path())?;
        let names = fs::read_dir(staged.path())?
            .map(|entry| entry.map(|entry| entry.file_name()))
            .collect::<io::Result<BTreeSet<_>>>()?;
        assert_eq!(
            names,
            [
                "libgstcoreelements.so",
                "libgstvideoconvert.so",
                "libgstvideoscale.so"
            ]
            .map(std::ffi::OsString::from)
            .into()
        );
        assert_eq!(
            fs::read(staged.path().join("libgstcoreelements.so"))?,
            b"libgstcoreelements.so"
        );
        Ok(())
    }

    #[test]
    fn missing_plugin_error_names_the_file_and_package() -> Result<()> {
        let host = tempfile::tempdir()?;
        let staged = tempfile::tempdir()?;
        let error = copy_plugins(
            "gstreamer1.0-plugins-good libgstpulseaudio.so # Audio capture and output",
            host.path(),
            staged.path(),
        )
        .err()
        .ok_or("Missing PulseAudio plugin was accepted")?;
        assert!(error.to_string().contains("libgstpulseaudio.so"));
        assert!(error.to_string().contains("gstreamer1.0-plugins-good"));
        Ok(())
    }

    #[test]
    fn checked_in_list_is_valid() -> Result<()> {
        let packages = packages()?;
        assert!(packages.contains(&"gstreamer1.0-pipewire"));
        assert_eq!(
            packages
                .iter()
                .filter(|&&package| package == "gstreamer1.0-plugins-base")
                .count(),
            1
        );
        Ok(())
    }
}
