use super::{directory, error, profile, Failure, Manager, Result};
use crate::computer::dev;
use std::{
    fs::{self, OpenOptions},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

impl Manager {
    /// Choose every mount from the same session binding, including the display socket.
    pub(super) fn storage(
        &self,
        agent: &str,
        binding: Option<&dev::Binding>,
    ) -> Result<(PathBuf, PathBuf, Option<fs::File>)> {
        directory(&self.root)?;
        let dir = self.root.join(agent);
        directory(&dir)?;
        if let Some(binding) = binding {
            let dir = binding.directory(dir)?;
            let profile = dir.join(dev::storage::PROFILE);
            return Ok((dir, profile, None));
        }
        if !self.shared_profiles.lock().contains(agent) {
            return Ok((dir.clone(), dir.join("chrome"), None));
        }
        let guard = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
            .open(self.root.join("owner-chrome.lock"))
            .map_err(|_| Failure::storage())?;
        rustix::fs::flock(&guard, rustix::fs::FlockOperation::NonBlockingLockExclusive).map_err(
            |_| {
                error(
                    409,
                    "Another Computer is using the shared browser profile. Stop it first.",
                )
            },
        )?;
        Ok((dir, self.root.join("owner-chrome"), Some(guard)))
    }
}
pub(super) fn prepare(dir: &Path, home: &str, profile: &Path, display: i64) -> Result<()> {
    for p in [
        dir,
        profile,
        &dir.join(home),
        &dir.join(home).join("chrome"),
        &dir.join("x11"),
        &profile.join("Default"),
    ] {
        directory(p)?;
    }
    profile::seed(profile)?;
    for p in ["vnc.sock".into(), format!("X{display}")] {
        let _ = fs::remove_file(dir.join("x11").join(p));
    }
    Ok(())
}
