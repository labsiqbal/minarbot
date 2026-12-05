//! Blob contents read through one `git cat-file --batch` process, so writing
//! many files costs one Git process instead of one per file.

use super::*;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout};

pub(super) struct Blobs {
    // Killed on drop.
    _child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

fn failed() -> Failure {
    error(400, "Git operation failed or exceeded its output limit.")
}

impl Blobs {
    pub(super) fn open(root: &Path) -> Result<Self> {
        let mut child = git(root, &args(&["cat-file", "--batch"]))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|_| failed())?;
        let input = child.stdin.take().ok_or_else(Failure::storage)?;
        let output = BufReader::new(child.stdout.take().ok_or_else(Failure::storage)?);
        Ok(Self {
            _child: child,
            input,
            output,
        })
    }

    /// The contents of blob `hash`, which holds `size` bytes.
    pub(super) async fn read(&mut self, hash: &str, size: u64) -> Result<Vec<u8>> {
        self.input
            .write_all(format!("{hash}\n").as_bytes())
            .await
            .map_err(|_| failed())?;
        self.input.flush().await.map_err(|_| failed())?;
        let mut header = Vec::new();
        (&mut self.output)
            .take(256)
            .read_until(b'\n', &mut header)
            .await
            .map_err(|_| failed())?;
        if header != format!("{hash} blob {size}\n").as_bytes() {
            return Err(failed());
        }
        let mut bytes = vec![0; usize::try_from(size + 1).map_err(|_| Failure::storage())?];
        self.output
            .read_exact(&mut bytes)
            .await
            .map_err(|_| failed())?;
        if bytes.pop() != Some(b'\n') {
            return Err(failed());
        }
        Ok(bytes)
    }
}
