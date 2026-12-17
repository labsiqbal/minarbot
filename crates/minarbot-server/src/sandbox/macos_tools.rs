//! Shared macOS read-only developer tool locations, filtered `PATH`, and
//! private scratch cleanup for `run_shell`, PDF/HTML helpers, and Sandboxed
//! agents.

use super::{canonical_path, PathRule};
use std::{
    collections::{BTreeSet, HashMap},
    fs::{self, OpenOptions},
    io::Write,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

/// Safe read-only subdirectories inside a Homebrew/MacPorts prefix.
///
/// `etc` and `var` are intentionally excluded because Homebrew stores service
/// configurations (which can hold credentials) under `etc` and local databases
/// or logs under `var`.
pub(crate) const HOMEBREW_SAFE_SUBDIRS: &[&str] = &[
    "bin",
    "sbin",
    "Cellar",
    "opt",
    "Frameworks",
    "lib",
    "include",
    "share",
    "Caskroom",
];

/// Per-user toolchain subdirectories shared by Linux `bwrap` and macOS
/// Seatbelt.
///
/// Never include `.cargo` itself because `~/.cargo/credentials.toml` can hold
/// registry tokens; only `.cargo/bin` is exposed, with `CARGO_HOME` pointed
/// into the sandbox's private home.
pub(crate) const USER_TOOLCHAIN_DIRS: &[&str] = &[
    ".cargo/bin",
    ".rustup",
    ".local/share/mise",
    ".local/bin",
    ".opencode/bin",
    ".bun",
    ".npm-global",
    ".volta",
];

/// Read-only subdirectories for a package prefix (`/opt/homebrew`, `/usr/local`,
/// `/opt/local`), excluding `etc` and `var`.
///
/// When `prefix` exists on the host, only existing safe subdirectories are
/// returned. When `prefix` does not exist on the host (for example when
/// rendering macOS policies in cross-platform tests on Linux), every safe
/// subdirectory under `prefix` is returned without granting `prefix` itself.
pub(crate) fn package_prefix_read_paths(prefix: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let check_exists = prefix.is_dir();
    for sub in HOMEBREW_SAFE_SUBDIRS {
        let candidate = prefix.join(sub);
        if !check_exists || candidate.exists() {
            push_canonical_pair(&mut out, &candidate);
        }
    }
    out
}

/// Extracts the enclosing `.app` bundle from an `xcode-select -p` developer
/// directory (for example `/Applications/Xcode.app/Contents/Developer` ->
/// `/Applications/Xcode.app`). Never returns `/Applications` itself.
pub(crate) fn xcode_bundle_from_developer_dir(dev_dir: &Path) -> Option<PathBuf> {
    if !dev_dir.is_absolute() {
        return None;
    }
    for ancestor in dev_dir.ancestors() {
        if ancestor
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
        {
            return Some(canonical_path(ancestor));
        }
    }
    None
}

/// Returns the `.app` bundle for the active `xcode-select` developer directory
/// on macOS, if an Xcode bundle is selected (as opposed to Command Line Tools).
pub(crate) fn selected_xcode_bundle() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        if let Some(dir) = std::env::var_os("DEVELOPER_DIR").filter(|v| !v.is_empty()) {
            return xcode_bundle_from_developer_dir(Path::new(&dir));
        }
        if let Ok(target) = fs::read_link("/var/db/xcode_select_link") {
            if let Some(bundle) = xcode_bundle_from_developer_dir(&target) {
                return Some(bundle);
            }
        }
        let output = std::process::Command::new("/usr/bin/xcode-select")
            .arg("-p")
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        let raw = String::from_utf8_lossy(&output.stdout);
        let trimmed = raw.trim();
        (!trimmed.is_empty())
            .then(|| xcode_bundle_from_developer_dir(Path::new(trimmed)))
            .flatten()
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

/// Read-only macOS tool surface shared by `run_shell` and Sandboxed agents.
#[derive(Clone, Debug, Default)]
pub(crate) struct MacosToolSurface {
    pub(crate) read_rules: Vec<PathRule>,
    pub(crate) read_roots: Vec<PathBuf>,
    pub(crate) rustup_home: Option<PathBuf>,
}

fn push_canonical_pair(out: &mut Vec<PathBuf>, path: &Path) {
    let canonical = canonical_path(path);
    if !out.contains(&canonical) {
        out.push(canonical);
    }
    if path.is_absolute() && !out.iter().any(|existing| existing == path) {
        out.push(path.to_path_buf());
    }
}

/// Builds the macOS read-only developer tool surface for a sandboxed shell or
/// agent: OS CLI directories, Command Line Tools, the selected Xcode bundle
/// (never `/Applications`), safe Homebrew subdirectories (never `etc` or
/// `var`), and the per-user toolchain directories Linux already exposes
/// (never `~/.cargo` itself).
pub(crate) fn dev_tool_surface(
    host_home: Option<&Path>,
    env: &HashMap<String, String>,
    xcode_developer_dir: Option<&Path>,
    homebrew_prefixes: &[&Path],
) -> MacosToolSurface {
    let mut read_roots = Vec::new();
    for base in [
        "/bin",
        "/usr/bin",
        "/usr/libexec",
        "/usr/share",
        "/private/var/db/timezone",
        "/Library/Developer/CommandLineTools",
    ] {
        read_roots.push(PathBuf::from(base));
    }

    if let Some(bundle) = xcode_developer_dir.and_then(xcode_bundle_from_developer_dir) {
        if !read_roots.contains(&bundle) {
            read_roots.push(bundle);
        }
    }

    for prefix in homebrew_prefixes {
        if prefix.is_dir() {
            for sub in HOMEBREW_SAFE_SUBDIRS {
                let candidate = prefix.join(sub);
                if candidate.exists() {
                    push_canonical_pair(&mut read_roots, &candidate);
                }
            }
        }
    }

    let mut rustup_home = None;
    let clean_home = host_home
        .filter(|h| h.is_absolute() && *h != Path::new("/"))
        .map(canonical_path);
    if let Some(home) = &clean_home {
        if home.is_dir() {
            for rel in USER_TOOLCHAIN_DIRS {
                let candidate = home.join(rel);
                if candidate.exists() {
                    let canonical = canonical_path(&candidate);
                    if *rel == ".rustup" {
                        rustup_home = Some(canonical.clone());
                    }
                    push_canonical_pair(&mut read_roots, &candidate);
                }
            }
        }
    }

    for key in ["MISE_DATA_DIR", "MISE_CACHE_DIR", "MISE_CONFIG_DIR"] {
        if let Some(dir) = env.get(key) {
            let p = Path::new(dir);
            if p.is_absolute() && p.exists() {
                let canonical = canonical_path(p);
                let is_forbidden_root = canonical == Path::new("/")
                    || clean_home
                        .as_ref()
                        .is_some_and(|home| canonical == *home || home.starts_with(&canonical));
                if !is_forbidden_root {
                    push_canonical_pair(&mut read_roots, p);
                }
            }
        }
    }

    let read_rules = read_roots
        .iter()
        .cloned()
        .map(PathRule::Subpath)
        .collect::<Vec<_>>();

    MacosToolSurface {
        read_rules,
        read_roots,
        rustup_home,
    }
}

/// Host-default macOS tool surface using the active `xcode-select` bundle and
/// standard Homebrew prefixes (`/opt/homebrew`, `/usr/local`).
pub(crate) fn host_dev_tool_surface(
    host_home: Option<&Path>,
    env: &HashMap<String, String>,
) -> MacosToolSurface {
    let selected = selected_xcode_bundle();
    dev_tool_surface(
        host_home,
        env,
        selected.as_deref(),
        &[Path::new("/opt/homebrew"), Path::new("/usr/local")],
    )
}

/// Builds a `PATH` string containing only directories readable inside the
/// sandbox (under `readable_roots`), preserving priority order and always
/// ending with `/usr/bin:/bin`.
pub(crate) fn sandbox_path(
    hydrated_path: &str,
    readable_roots: &[PathBuf],
    extra_bins: &[PathBuf],
) -> String {
    let is_readable = |dir: &Path| {
        if !dir.is_absolute() {
            return false;
        }
        let canonical = canonical_path(dir);
        readable_roots
            .iter()
            .any(|root| dir.starts_with(root) || canonical.starts_with(root))
    };

    let mut entries = Vec::new();
    let mut seen = BTreeSet::new();
    let mut push_if_allowed = |dir: &Path, require_dir: bool| {
        if !is_readable(dir) {
            return;
        }
        if require_dir && !dir.is_dir() {
            return;
        }
        if let Some(raw) = dir.to_str() {
            if !raw.is_empty() && seen.insert(raw.to_owned()) {
                entries.push(raw.to_owned());
            }
        }
    };

    for dir in extra_bins {
        push_if_allowed(dir, false);
    }
    for entry in hydrated_path
        .split(':')
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        push_if_allowed(Path::new(entry), false);
    }
    for standard in [
        "/opt/homebrew/bin",
        "/opt/homebrew/sbin",
        "/usr/local/bin",
        "/usr/local/sbin",
    ] {
        push_if_allowed(Path::new(standard), true);
    }
    for core in ["/usr/bin", "/bin"] {
        push_if_allowed(Path::new(core), false);
    }
    if entries.is_empty() {
        return "/usr/bin:/bin".to_owned();
    }
    entries.join(":")
}

/// Per-invocation private scratch directory that securely overwrites and
/// removes any staged files under `<scratch>/private` on drop (normal exit,
/// timeout, or task cancellation).
#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
pub(crate) struct PrivateScratch {
    dir: tempfile::TempDir,
    wipe_private: bool,
}

#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
impl PrivateScratch {
    pub(crate) fn new(wipe_private: bool) -> std::io::Result<Self> {
        let dir = tempfile::tempdir()?;
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700))?;
        Ok(Self { dir, wipe_private })
    }

    pub(crate) fn path(&self) -> &Path {
        self.dir.path()
    }
}

impl Drop for PrivateScratch {
    fn drop(&mut self) {
        if self.wipe_private {
            wipe_directory_contents(&self.dir.path().join("private"), 0);
        }
    }
}

fn wipe_directory_contents(dir: &Path, depth: usize) {
    if depth > 8 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            let _ = fs::remove_file(&path);
        } else if meta.is_dir() {
            let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o700));
            wipe_directory_contents(&path, depth + 1);
            let _ = fs::remove_dir(&path);
        } else if meta.is_file() {
            overwrite_and_remove_file(&path, meta.len());
        }
    }
    let _ = fs::remove_dir(dir);
}

fn overwrite_and_remove_file(path: &Path, len: u64) {
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    if let Ok(mut file) = OpenOptions::new().write(true).open(path) {
        let zeros = [0u8; 4096];
        let mut remaining = len as usize;
        while remaining > 0 {
            let chunk = remaining.min(zeros.len());
            if file.write_all(&zeros[..chunk]).is_err() {
                break;
            }
            remaining -= chunk;
        }
        let _ = file.sync_data();
        let _ = file.set_len(0);
    }
    let _ = fs::remove_file(path);
}
