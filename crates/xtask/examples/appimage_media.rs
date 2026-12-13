// Run with xvfb-run, as described in desktop/tauri/README.md.

#[cfg(not(target_os = "linux"))]
fn main() -> Result<(), &'static str> {
    Err("This probe runs on Linux.")
}

#[cfg(target_os = "linux")]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    linux::run()
}

#[cfg(target_os = "linux")]
#[path = "appimage_media/linux.rs"]
mod linux;
