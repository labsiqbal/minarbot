//! Native code inside the crates a release links. A crate that declares
//! `links` builds or links a C, C++ or assembly library, and that library may
//! carry its own license, kept in a subdirectory the crate's top-level license
//! files do not cover. Every such crate a release links needs an entry here
//! that says where that library's notice is, so adding one without a decision
//! stops the release.

/// What the native library behind a crate's `links` key needs in the notice.
pub enum Native {
    /// Files inside the crate, relative to its root, that hold the notice of
    /// the library it bundles.
    Notices(&'static [&'static str]),
    /// The crate's own license files cover the library, or it needs none; a
    /// comment on the entry says why.
    Covered,
    /// It links a library of the operating system, which Minarbot does not
    /// ship.
    System,
}

/// Every crate with a `links` key that a release links, by name.
pub const NATIVE: [(&str, Native); 19] = [
    ("whisper-rs-sys", Native::Notices(&["whisper.cpp/LICENSE"])),
    // bundles SQLite, which is in the public domain
    ("libsqlite3-sys", Native::Covered),
    // its LICENSE covers the BoringSSL-derived C and assembly
    ("ring", Native::Covered),
    // its LICENSE covers the C runtime it compiles
    ("tree-sitter", Native::Covered),
    // declares links only to keep one version; no C
    ("tree-sitter-language", Native::Covered),
    // declares links only to keep one version; no C
    ("rayon-core", Native::Covered),
    // declares links only to keep one version; no C
    ("prettyplease", Native::Covered),
    // declares links only to keep one version; no C
    ("wasm-bindgen-shared", Native::Covered),
    // its license files cover the C helper it compiles
    ("objc2-exception-helper", Native::Covered),
    // declares links to pass permission data to build scripts; no C
    ("tauri", Native::Covered),
    // declares links to pass permission data to build scripts; no C
    ("tauri-plugin-dialog", Native::Covered),
    // declares links to pass permission data to build scripts; no C
    ("tauri-plugin-fs", Native::Covered),
    // declares links to pass permission data to build scripts; no C
    ("tauri-plugin-opener", Native::Covered),
    // declares links to pass permission data to build scripts; no C
    ("tauri-plugin-updater", Native::Covered),
    ("libdbus-sys", Native::System),
    ("atk-sys", Native::System),
    ("gdk-sys", Native::System),
    ("gtk-sys", Native::System),
    ("webkit2gtk-sys", Native::System),
];

/// The entry for crate `name`, if it has one.
pub fn native(name: &str) -> Option<&'static Native> {
    NATIVE
        .iter()
        .find(|(crate_name, _)| *crate_name == name)
        .map(|(_, native)| native)
}
