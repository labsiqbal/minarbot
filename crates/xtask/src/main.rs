#[cfg(unix)]
mod android;

#[cfg(all(unix, test))]
mod ci_scope;

mod desktop;

#[cfg(unix)]
pub const REPOSITORY: &str = "labsiqbal/minarbot";

#[cfg(unix)]
mod engine_smoke;

#[cfg(unix)]
mod file_size;

#[cfg(unix)]
mod gates;

#[cfg(unix)]
mod github;

#[cfg(unix)]
mod glibc;

#[cfg(all(unix, test))]
mod installers;

#[cfg(unix)]
mod leptos;

#[cfg(test)]
mod platform_docs;

#[cfg(unix)]
mod preview;

#[cfg(unix)]
mod release;

#[cfg(unix)]
mod provenance;

#[cfg(all(unix, test))]
mod release_port;

#[cfg(test)]
mod request_limits;

#[cfg(unix)]
mod served;

#[cfg(unix)]
mod smoke;

#[cfg(unix)]
mod string_slices;

#[cfg(unix)]
mod test_seams;

#[cfg(unix)]
include!("unix.rs");

#[cfg(windows)]
fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let result = match args.split_first() {
        Some((command, args)) if command == "desktop" => desktop::command(args),
        _ => Err("Windows supports cargo xtask desktop.".into()),
    };
    if let Err(error) = result {
        eprintln!("Error: {error}");
        std::process::exit(1);
    }
}
