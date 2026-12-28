//! Builds the Dev Computer image on this machine: the release's Computer image
//! plus development tools and the server that is running.

use super::super::{error, runtime::Runtime, setup::Backend, Result};
use crate::{web::Failure, AppState};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{io::Read, path::Path, time::Duration};
use tokio::sync::watch;

const FILES: [(&str, &str); 3] = [
    (
        "Containerfile",
        include_str!("../../../../../computer/image/dev/Containerfile"),
    ),
    (
        "entry",
        include_str!("../../../../../computer/image/dev/entry"),
    ),
    (
        "gitconfig",
        include_str!("../../../../../computer/image/dev/gitconfig"),
    ),
];
const SERVER: &str = "/proc/self/exe";
/// How long a caller waits for an image that only needs to be found.
const FIND: Duration = Duration::from_secs(10);

#[derive(Clone, PartialEq)]
pub(crate) enum Phase {
    Idle,
    Preparing,
    Ready(String),
    Failed(String),
}

pub(crate) struct Image(watch::Sender<Phase>);
impl Default for Image {
    fn default() -> Self {
        Self(watch::channel(Phase::Idle).0)
    }
}
impl Image {
    pub fn tag(&self) -> Result<String> {
        match &*self.0.borrow() {
            Phase::Ready(tag) => Ok(tag.clone()),
            Phase::Failed(message) => Err(error(503, message.clone())),
            _ => Err(error(503, PREPARING)),
        }
    }
    pub fn status(&self) -> Value {
        match &*self.0.borrow() {
            Phase::Idle => json!({"state":"idle"}),
            Phase::Preparing => json!({"state":"preparing"}),
            Phase::Ready(_) => json!({"state":"ready"}),
            Phase::Failed(message) => json!({"state":"failed","message":message}),
        }
    }
    #[cfg(test)]
    pub fn set(&self, phase: Phase) {
        self.0.send_replace(phase);
    }
}

const PREPARING: &str =
    "The Dev Computer image is being prepared. This takes several minutes the first time; try again later.";

/// Starts preparing the image unless it is ready, and waits briefly for it.
pub(crate) async fn ensure(state: &AppState) -> Result<()> {
    let image = &state.computer.dev.image;
    let mut phase = image.0.subscribe();
    begin(state)?;
    let _ = tokio::time::timeout(
        FIND,
        phase.wait_for(|phase| !matches!(phase, Phase::Preparing)),
    )
    .await;
    image.tag().map(drop)
}

pub(crate) fn no_runtime() -> crate::web::Failure {
    error(
        409,
        "Dev Computer needs rootless Podman or Docker on this device.",
    )
}

pub(crate) fn begin(state: &AppState) -> Result<()> {
    let (runtime, base) = match state.computer.setup.backend() {
        Some(Backend::Container { runtime, image }) => (runtime, image),
        Some(Backend::Host) => return Err(no_runtime()),
        None => return Err(error(403, "Set up Computer on this device first.")),
    };
    let started = state.computer.dev.image.0.send_if_modified(|phase| {
        let start = matches!(phase, Phase::Idle | Phase::Failed(_));
        if start {
            *phase = Phase::Preparing;
        }
        start
    });
    if started {
        let state = state.clone();
        crate::supervisor::spawn("Dev Computer image", async move {
            let scope = &state.computer.root;
            let result = crate::supervisor::caught(prepare(&runtime, &base, scope))
                .await
                .unwrap_or_else(|| Err(error(500, crate::supervisor::INTERNAL_ERROR)));
            let ready = result.is_ok();
            state.computer.dev.image.0.send_replace(match result {
                Ok(tag) => Phase::Ready(tag),
                Err(failure) => Phase::Failed(failure.message),
            });
            if ready {
                super::super::control::restore_always_on(&state).await;
            }
        });
    }
    Ok(())
}

async fn prepare(runtime: &Runtime, base: &str, scope: &Path) -> Result<String> {
    let input = base.to_owned();
    let version = crate::supervisor::spawn_blocking("Dev Computer image", move || {
        let mut hash = Sha256::new();
        for part in [input.as_str()].into_iter().chain(FILES.map(|file| file.1)) {
            hash.update((part.len() as u64).to_le_bytes());
            hash.update(part);
        }
        let mut server = std::fs::File::open(SERVER)?;
        let mut chunk = vec![0; 1 << 20];
        loop {
            let size = server.read(&mut chunk)?;
            if size == 0 {
                return Ok::<_, std::io::Error>(format!("{:x}", hash.finalize()));
            }
            hash.update(&chunk[..size]);
        }
    })
    .await
    .map_err(|_| Failure::storage())?
    .map_err(|_| Failure::storage())?;
    let scope = format!("{:x}", Sha256::digest(scope.as_os_str().as_encoded_bytes()));
    let repository = format!("localhost/minarbot-dev-computer-{}", &scope[..12]);
    let tag = format!("{repository}:{}", &version[..24]);
    if runtime.has_tag(&tag).await {
        return Ok(tag);
    }
    let context = crate::supervisor::spawn_blocking("Dev Computer image", || {
        let context = tempfile::Builder::new()
            .prefix("minarbot-dev-image-")
            .tempdir()?;
        for (name, text) in FILES {
            std::fs::write(context.path().join(name), text)?;
        }
        std::fs::copy(SERVER, context.path().join("minarbot-server"))?;
        Ok::<_, std::io::Error>(context)
    })
    .await
    .map_err(|_| Failure::storage())?
    .map_err(|_| error(503, "The Dev Computer image could not be prepared on disk."))?;
    runtime.build(&tag, base, context.path()).await?;
    runtime.prune(&repository, &tag).await;
    Ok(tag)
}
