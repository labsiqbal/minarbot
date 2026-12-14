use super::*;
use flate2::{write::GzEncoder, Compression};

/// A minimal 64-bit little-endian ELF file for `machine` whose only section
/// content is a `.gnu.version_r` needing `versions` from libc.so.6.
pub fn elf(machine: u16, versions: &[&str]) -> Vec<u8> {
    let mut strings = b"\0libc.so.6\0".to_vec();
    let mut names = Vec::new();
    for version in versions {
        names.push(strings.len() as u32);
        strings.extend_from_slice(version.as_bytes());
        strings.push(0);
    }
    while !strings.len().is_multiple_of(4) {
        strings.push(0);
    }
    let strings_offset = 64u64;
    let need_offset = strings_offset + strings.len() as u64;
    let mut need = Vec::new();
    need.extend_from_slice(&1u16.to_le_bytes());
    need.extend_from_slice(&(versions.len() as u16).to_le_bytes());
    need.extend_from_slice(&1u32.to_le_bytes());
    need.extend_from_slice(&16u32.to_le_bytes());
    need.extend_from_slice(&0u32.to_le_bytes());
    for (index, name) in names.iter().enumerate() {
        need.extend_from_slice(&0u32.to_le_bytes());
        need.extend_from_slice(&0u16.to_le_bytes());
        need.extend_from_slice(&(index as u16 + 2).to_le_bytes());
        need.extend_from_slice(&name.to_le_bytes());
        let next: u32 = if index + 1 == names.len() { 0 } else { 16 };
        need.extend_from_slice(&next.to_le_bytes());
    }
    let sections = need_offset + need.len() as u64;
    let mut bytes = vec![0u8; 64];
    bytes[..8].copy_from_slice(b"\x7fELF\x02\x01\x01\x00");
    bytes[16..18].copy_from_slice(&3u16.to_le_bytes());
    bytes[18..20].copy_from_slice(&machine.to_le_bytes());
    bytes[20..24].copy_from_slice(&1u32.to_le_bytes());
    bytes[40..48].copy_from_slice(&sections.to_le_bytes());
    bytes[52..54].copy_from_slice(&64u16.to_le_bytes());
    bytes[54..56].copy_from_slice(&56u16.to_le_bytes());
    bytes[58..60].copy_from_slice(&64u16.to_le_bytes());
    bytes[60..62].copy_from_slice(&3u16.to_le_bytes());
    bytes.extend_from_slice(&strings);
    bytes.extend_from_slice(&need);
    let section = |kind: u32, offset: u64, size: u64, link: u32, info: u32| {
        let mut header = vec![0u8; 64];
        header[4..8].copy_from_slice(&kind.to_le_bytes());
        header[24..32].copy_from_slice(&offset.to_le_bytes());
        header[32..40].copy_from_slice(&size.to_le_bytes());
        header[40..44].copy_from_slice(&link.to_le_bytes());
        header[44..48].copy_from_slice(&info.to_le_bytes());
        header
    };
    bytes.extend(section(0, 0, 0, 0, 0));
    bytes.extend(section(3, strings_offset, strings.len() as u64, 0, 0));
    bytes.extend(section(
        SHT_GNU_VERNEED,
        need_offset,
        need.len() as u64,
        1,
        1,
    ));
    bytes
}

/// A gzip tar stream of `files`, each a name and its bytes.
pub fn tar_gz(files: &[(&str, &[u8])]) -> Result<Vec<u8>> {
    let mut builder = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
    for (name, bytes) in files {
        let mut header = tar::Header::new_ustar();
        header.set_size(bytes.len() as u64);
        header.set_mode(0o755);
        header.set_cksum();
        builder.append_data(&mut header, name, *bytes)?;
    }
    Ok(builder.into_inner()?.finish()?)
}

/// A Debian package whose data holds `files`, as Tauri bundles it.
pub fn deb(files: &[(&str, &[u8])]) -> Result<Vec<u8>> {
    let mut bytes = b"!<arch>\n".to_vec();
    let control = tar_gz(&[("control", b"Package: minarbot\n")])?;
    let data = tar_gz(files)?;
    for (name, member) in [
        ("debian-binary", b"2.0\n".to_vec()),
        ("control.tar.gz", control),
        ("data.tar.gz", data),
    ] {
        bytes.extend(
            format!(
                "{name:<16}{:<12}{:<6}{:<6}{:<8}{:<10}`\n",
                0,
                0,
                0,
                100_644,
                member.len()
            )
            .bytes(),
        );
        bytes.extend_from_slice(&member);
        if member.len() % 2 == 1 {
            bytes.push(b'\n');
        }
    }
    Ok(bytes)
}

#[test]
fn accepts_what_ubuntu_22_04_provides() -> Result<()> {
    let bytes = elf(
        62,
        &["GLIBC_2.2.5", "GLIBC_2.17", "GLIBC_2.35", "GLIBC_PRIVATE"],
    );
    assert_eq!(
        needs(&bytes)?.ok_or("Not read as ELF.")?.len(),
        4,
        "every GLIBC need is read"
    );
    assert!(check("server", &bytes)?);
    assert!(!check("notes.txt", b"plain text")?);
    Ok(())
}

#[test]
fn refuses_a_binary_built_on_a_newer_glibc() -> Result<()> {
    for newer in ["GLIBC_2.36", "GLIBC_2.39", "GLIBC_ABI_DT_RELR"] {
        let bytes = elf(183, &["GLIBC_2.17", newer]);
        let error = check("bin/minarbot-server", &bytes)
            .err()
            .ok_or("A newer GLIBC passed.")?
            .to_string();
        assert!(error.contains(newer), "{error}");
        assert!(error.contains("bin/minarbot-server"), "{error}");
    }
    let bytes = elf(62, &["GLIBC_2.35"]);
    assert!(check("cut", &bytes[..bytes.len() - 40]).is_err());
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
fn reads_the_needs_of_a_real_linker_output() -> Result<()> {
    let bytes = fs::read(env::current_exe()?)?;
    let versions = needs(&bytes)?.ok_or("The test binary is not ELF.")?;
    assert!(
        versions
            .iter()
            .any(|version| version.starts_with("GLIBC_2.")),
        "{versions:?}"
    );
    Ok(())
}

#[test]
fn checks_every_binary_inside_archives_and_debian_packages() -> Result<()> {
    let directory = scratch("glibc-archives-")?;
    let old = elf(62, &["GLIBC_2.34"]);
    let new = elf(62, &["GLIBC_2.39"]);
    let runtime = directory.path().join("minarbot-1.0.0-linux-x86_64.tar.gz");
    fs::write(
        &runtime,
        tar_gz(&[("./bin/minarbot-server", &old), ("./LICENSE", b"license")])?,
    )?;
    assert_eq!(check_path(&runtime)?, 1);
    fs::write(&runtime, tar_gz(&[("./bin/minarbot-launcher", &new)])?)?;
    assert!(check_path(&runtime).is_err_and(|e| e.to_string().contains("minarbot-launcher")));
    let package = directory
        .path()
        .join("Minarbot-Tauri-1.0.0-linux-x86_64.deb");
    fs::write(&package, deb(&[("./usr/bin/minarbot", &old)])?)?;
    assert_eq!(check_path(&package)?, 1);
    fs::write(&package, deb(&[("./usr/bin/minarbot", &new)])?)?;
    assert!(check_path(&package).is_err_and(|e| e.to_string().contains("GLIBC_2.39")));
    fs::write(&package, b"not a package")?;
    assert!(check_path(&package).is_err());
    assert!(command(&[directory.path().join("empty").display().to_string()]).is_err());
    Ok(())
}
