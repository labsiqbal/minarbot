//! The GLIBC gate: a shipped Linux binary may only need symbol versions that
//! the oldest supported Linux provides. It reads each ELF file's version
//! needs (`.gnu.version_r`) directly, so it runs the same on every runner and
//! on the owner's machine without `objdump`.
use super::*;
use flate2::read::GzDecoder;
use std::collections::BTreeSet;

#[cfg(test)]
pub mod tests;

/// The newest GLIBC symbol version a shipped Linux binary may need: GLIBC
/// 2.35 of Ubuntu 22.04 LTS, the oldest Linux the README supports. Debian 12
/// (2.36) and later distributions run anything that passes.
pub const NEWEST: [u32; 2] = [2, 35];

const SHT_GNU_VERNEED: u32 = 0x6fff_fffe;
const PT_DYNAMIC: u32 = 2;
const PRIVATE: &str = "GLIBC_PRIVATE";

struct Elf<'a> {
    bytes: &'a [u8],
    little: bool,
    wide: bool,
}

impl Elf<'_> {
    fn slice(&self, offset: u64, len: u64) -> Result<&[u8]> {
        let start = usize::try_from(offset)?;
        let end = start
            .checked_add(usize::try_from(len)?)
            .filter(|end| *end <= self.bytes.len())
            .ok_or("Truncated ELF file.")?;
        Ok(&self.bytes[start..end])
    }

    fn int(&self, offset: u64, size: u64) -> Result<u64> {
        let bytes = self.slice(offset, size)?;
        let mut value = 0u64;
        for index in 0..bytes.len() {
            let byte = if self.little {
                bytes[bytes.len() - 1 - index]
            } else {
                bytes[index]
            };
            value = value << 8 | u64::from(byte);
        }
        Ok(value)
    }

    fn u16(&self, offset: u64) -> Result<u64> {
        self.int(offset, 2)
    }

    fn u32(&self, offset: u64) -> Result<u64> {
        self.int(offset, 4)
    }

    /// An address or offset: 8 bytes in ELF64, 4 in ELF32.
    fn word(&self, offset: u64) -> Result<u64> {
        self.int(offset, if self.wide { 8 } else { 4 })
    }

    fn string(&self, table: (u64, u64), offset: u64) -> Result<&str> {
        let bytes = self.slice(table.0, table.1)?;
        let rest = bytes
            .get(usize::try_from(offset)?..)
            .ok_or("Invalid ELF string offset.")?;
        let end = rest
            .iter()
            .position(|byte| *byte == 0)
            .ok_or("Unterminated ELF string.")?;
        Ok(std::str::from_utf8(&rest[..end])?)
    }

    /// Offset and size of section `index`, plus its type and linked section.
    fn section(&self, index: u64) -> Result<(u32, u64, u64, u64, u64)> {
        let (shoff, shentsize) = if self.wide {
            (self.word(40)?, self.u16(58)?)
        } else {
            (self.word(32)?, self.u16(46)?)
        };
        let base = shoff + index * shentsize;
        let wide = |w: u64, n: u64| if self.wide { w } else { n };
        Ok((
            u32::try_from(self.u32(base + 4)?)?,
            self.word(base + wide(24, 16))?,
            self.word(base + wide(32, 20))?,
            self.u32(base + wide(40, 24))?,
            self.u32(base + wide(44, 28))?,
        ))
    }
}

/// The `GLIBC_*` symbol versions an ELF file needs, or `None` when the bytes
/// are not an ELF file.
pub fn needs(bytes: &[u8]) -> Result<Option<BTreeSet<String>>> {
    if !bytes.starts_with(b"\x7fELF") {
        return Ok(None);
    }
    let elf = Elf {
        bytes,
        wide: match bytes.get(4) {
            Some(1) => false,
            Some(2) => true,
            _ => return Err("Unknown ELF class.".into()),
        },
        little: match bytes.get(5) {
            Some(1) => true,
            Some(2) => false,
            _ => return Err("Unknown ELF byte order.".into()),
        },
    };
    let (shoff, mut shnum, phoff, phentsize, phnum) = if elf.wide {
        (
            elf.word(40)?,
            elf.u16(60)?,
            elf.word(32)?,
            elf.u16(54)?,
            elf.u16(56)?,
        )
    } else {
        (
            elf.word(32)?,
            elf.u16(48)?,
            elf.word(28)?,
            elf.u16(42)?,
            elf.u16(44)?,
        )
    };
    if shoff != 0 && shnum == 0 {
        // Extended numbering keeps the section count in section 0.
        shnum = elf.section(0)?.2;
    }
    let mut versions = BTreeSet::new();
    if shoff == 0 {
        // Without section headers the needs cannot be read; only a static
        // executable, which has no dynamic segment, needs none.
        for index in 0..phnum {
            if elf.u32(phoff + index * phentsize)? == u64::from(PT_DYNAMIC) {
                return Err("Dynamic ELF file without section headers.".into());
            }
        }
        return Ok(Some(versions));
    }
    if shnum > 1 << 16 {
        return Err("Too many ELF sections.".into());
    }
    for index in 0..shnum {
        let (kind, offset, size, link, count) = elf.section(index)?;
        if kind != SHT_GNU_VERNEED {
            continue;
        }
        let (_, strings_offset, strings_size, _, _) = elf.section(link)?;
        let strings = (strings_offset, strings_size);
        let end = offset + size;
        let mut need = offset;
        for _ in 0..count {
            if need + 16 > end {
                return Err("Truncated ELF version needs.".into());
            }
            let mut aux = need + elf.u32(need + 8)?;
            for _ in 0..elf.u16(need + 2)? {
                if aux + 16 > end {
                    return Err("Truncated ELF version needs.".into());
                }
                let name = elf.string(strings, elf.u32(aux + 8)?)?;
                if name.starts_with("GLIBC_") {
                    versions.insert(name.to_owned());
                }
                let next = elf.u32(aux + 12)?;
                if next == 0 {
                    break;
                }
                aux += next;
            }
            let next = elf.u32(need + 12)?;
            if next == 0 {
                break;
            }
            need += next;
        }
    }
    Ok(Some(versions))
}

fn too_new(version: &str) -> Result<bool> {
    if version == PRIVATE {
        // Only glibc's own libraries use it; it sets no minimum version.
        return Ok(false);
    }
    let Some(numbers) = version
        .strip_prefix("GLIBC_")
        .filter(|rest| rest.bytes().next().is_some_and(|b| b.is_ascii_digit()))
    else {
        // GLIBC_ABI_DT_RELR (2.36) and any later ABI marker.
        return Ok(true);
    };
    let numbers = numbers
        .split('.')
        .map(str::parse::<u32>)
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|_| format!("Invalid GLIBC version {version}."))?;
    Ok(numbers.as_slice() > NEWEST.as_slice())
}

/// Fails when `bytes` is an ELF file that needs a GLIBC newer than
/// [`NEWEST`]. Returns whether `bytes` was an ELF file.
pub fn check(name: &str, bytes: &[u8]) -> Result<bool> {
    let Some(versions) = needs(bytes).map_err(|error| format!("{name}: {error}"))? else {
        return Ok(false);
    };
    let mut newer = Vec::new();
    for version in &versions {
        if too_new(version)? {
            newer.push(version.as_str());
        }
    }
    if !newer.is_empty() {
        return Err(format!(
            "{name} needs {}, newer than GLIBC {}.{} of Ubuntu 22.04, the oldest supported Linux. Build it on Ubuntu 22.04.",
            newer.join(", "),
            NEWEST[0],
            NEWEST[1],
        )
        .into());
    }
    Ok(true)
}

/// Checks every regular file of a tar stream. Returns the ELF file count.
fn check_tar(label: &str, stream: impl Read) -> Result<usize> {
    let mut archive = tar::Archive::new(stream);
    let mut count = 0;
    for entry in archive.entries()? {
        let mut entry = entry?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let name = format!("{label}:{}", entry.path()?.display());
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes)?;
        count += usize::from(check(&name, &bytes)?);
    }
    Ok(count)
}

/// Checks the `data.tar.gz` member of a Debian package.
pub fn check_deb(path: &Path) -> Result<usize> {
    let label = path.display().to_string();
    let bytes = fs::read(path)?;
    let mut rest = bytes
        .strip_prefix(b"!<arch>\n")
        .ok_or_else(|| format!("{label} is not a Debian package."))?;
    while rest.len() >= 60 {
        let (header, body) = rest.split_at(60);
        let name = std::str::from_utf8(&header[..16])?.trim_end();
        let size: usize = std::str::from_utf8(&header[48..58])?.trim().parse()?;
        let member = body
            .get(..size)
            .ok_or_else(|| format!("Truncated Debian package {label}."))?;
        match name.trim_end_matches('/') {
            "data.tar.gz" => return check_tar(&label, GzDecoder::new(member)),
            other if other.starts_with("data.tar") => {
                return Err(format!("{label} uses an unsupported {other}.").into())
            }
            _ => {}
        }
        rest = &body[(size + size % 2).min(body.len())..];
    }
    Err(format!("{label} has no data.tar.gz.").into())
}

fn check_tree(path: &Path) -> Result<usize> {
    let metadata = fs::symlink_metadata(path)?;
    if metadata.is_dir() {
        let mut count = 0;
        for entry in fs::read_dir(path)? {
            count += check_tree(&entry?.path())?;
        }
        Ok(count)
    } else if metadata.is_file() {
        Ok(usize::from(check(
            &path.display().to_string(),
            &fs::read(path)?,
        )?))
    } else {
        Ok(0)
    }
}

/// Unpacks an AppImage of this machine's architecture with its own runtime
/// and checks every file inside.
fn check_appimage(path: &Path) -> Result<usize> {
    let stage = scratch("minarbot-appimage-")?;
    let executable = stage.path().join("bundle.AppImage");
    fs::copy(path, &executable)?;
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700))?;
    let unpacked = Command::new(&executable)
        .arg("--appimage-extract")
        .current_dir(stage.path())
        .stdout(std::process::Stdio::null())
        .status()?;
    if !unpacked.success() {
        return Err(format!("Cannot unpack {}.", path.display()).into());
    }
    check_tree(&stage.path().join("squashfs-root"))
}

/// Checks a runtime archive, Debian package, AppImage, directory or file.
pub fn check_path(path: &Path) -> Result<usize> {
    let name = path.to_string_lossy();
    if name.ends_with(".tar.gz") || name.ends_with(".tgz") {
        check_tar(&name, GzDecoder::new(File::open(path)?))
    } else if name.ends_with(".deb") {
        check_deb(path)
    } else if name.ends_with(".AppImage") {
        check_appimage(path)
    } else {
        check_tree(path)
    }
}

/// `cargo xtask glibc <path>...`: the CI gate before Linux builds are uploaded.
pub fn command(args: &[String]) -> Result<()> {
    if args.is_empty() || args.iter().any(|arg| arg.starts_with('-')) {
        return Err("Pass cargo xtask glibc the files or directories to check.".into());
    }
    for arg in args {
        let count = check_path(Path::new(arg))?;
        if count == 0 {
            return Err(format!("{arg} holds no Linux executable to check.").into());
        }
        println!(
            "{arg}: {count} ELF files need at most GLIBC {}.{}.",
            NEWEST[0], NEWEST[1]
        );
    }
    Ok(())
}
