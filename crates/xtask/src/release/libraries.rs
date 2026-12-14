//! The shared libraries a Linux runtime binary may load. The server and the
//! launcher must start on any glibc Linux, headless servers and minimal
//! containers included, so they may need only the C and C++ runtime that every
//! such system has. Anything else, such as the D-Bus client library the
//! server once linked for the keyring, would stop them from starting where it
//! is not installed.

use super::*;

/// Library names a runtime binary may need, by the start of their file name.
const ALLOWED: [&str; 10] = [
    "linux-vdso.so",
    "linux-gate.so",
    "ld-linux",
    "libc.so",
    "libm.so",
    "libgcc_s.so",
    "libstdc++.so",
    "libpthread.so",
    "libdl.so",
    "librt.so",
];

/// Fails when `binary` needs a shared library outside [`ALLOWED`].
pub fn check(binary: &Path) -> Result<()> {
    let extra = outside(&output(Command::new("ldd").arg(binary))?);
    if extra.is_empty() {
        return Ok(());
    }
    Err(format!(
        "{} needs {}, which not every Linux system has. Link it statically or drop the dependency.",
        binary.display(),
        extra.join(", ")
    )
    .into())
}

/// The libraries `ldd` lists that are not allowed.
fn outside(ldd: &str) -> Vec<String> {
    ldd.lines()
        .filter_map(|line| line.split_whitespace().next())
        .filter_map(|library| library.rsplit('/').next())
        .filter(|name| !name.is_empty() && !ALLOWED.iter().any(|start| name.starts_with(start)))
        .map(str::to_owned)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_c_and_cpp_runtime_pass() -> Result<()> {
        let ldd = "\tlinux-vdso.so.1 (0x00007eb7bc1ce000)
\tlibdbus-1.so.3 => /lib/x86_64-linux-gnu/libdbus-1.so.3 (0x00007eb7bc160000)
\tlibstdc++.so.6 => /lib/x86_64-linux-gnu/libstdc++.so.6 (0x00007eb7b5e00000)
\tlibgcc_s.so.1 => /lib/x86_64-linux-gnu/libgcc_s.so.1 (0x00007eb7bc132000)
\tlibm.so.6 => /lib/x86_64-linux-gnu/libm.so.6 (0x00007eb7b6117000)
\tlibc.so.6 => /lib/x86_64-linux-gnu/libc.so.6 (0x00007eb7b5a00000)
\t/lib64/ld-linux-x86-64.so.2 (0x00007eb7bc1d0000)
\tlibsystemd.so.0 => /lib/x86_64-linux-gnu/libsystemd.so.0 (0x00007eb7b5d20000)
";
        assert_eq!(outside(ldd), ["libdbus-1.so.3", "libsystemd.so.0"]);
        let aarch64 = "\tlinux-vdso.so.1 (0x0000ffff9c5f1000)
\tlibc.so.6 => /lib/aarch64-linux-gnu/libc.so.6 (0x0000ffff9c400000)
\t/lib/ld-linux-aarch64.so.1 (0x0000ffff9c5b4000)
";
        assert!(outside(aarch64).is_empty());
        Ok(())
    }
}
