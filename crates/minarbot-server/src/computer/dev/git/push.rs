//! Read and validate every git-receive-pack command before sending anything
//! upstream. The packfile following the flush packet can stream unchanged.
use crate::data::development::github::work_branch;
use axum::body::{Body, Bytes};
use futures_util::{stream, StreamExt};
use std::time::Duration;

const MAX_COMMANDS: usize = 64 * 1024;

fn command(line: &[u8], first: bool, prefixes: &str) -> bool {
    let Ok(line) = std::str::from_utf8(line) else {
        return false;
    };
    let line = line.strip_suffix('\n').unwrap_or(line);
    let update = match line.split_once('\0') {
        Some((command, capabilities))
            if first
                && !capabilities.contains(['\0', '\n', '\r'])
                && !capabilities
                    .split_ascii_whitespace()
                    .any(|v| matches!(v, "push-cert" | "push-options")) =>
        {
            command
        }
        Some(_) => return false,
        None => line,
    };
    let mut parts = update.split(' ');
    let (Some(old), Some(new), Some(reference), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    old.len() == 40
        && old.bytes().all(|b| b.is_ascii_hexdigit())
        && crate::data::development::github::sha(new)
        && reference
            .strip_prefix("refs/heads/")
            .is_some_and(|name| work_branch(prefixes, name))
}

/// None needs more bytes. Some(false) is a definitive refusal.
fn commands(data: &[u8], offset: &mut usize, prefixes: &str) -> Option<bool> {
    loop {
        let frame = data.get(*offset..)?;
        let header = frame.get(..4)?;
        if !header.iter().all(u8::is_ascii_hexdigit) {
            return Some(false);
        }
        let size = usize::from_str_radix(std::str::from_utf8(header).ok()?, 16).ok()?;
        if size == 0 {
            return Some(*offset > 0);
        }
        if size <= 4
            || *offset + size > MAX_COMMANDS
            || !command(frame.get(4..size)?, *offset == 0, prefixes)
        {
            return Some(false);
        }
        *offset += size;
    }
}

pub(super) async fn checked(body: Body, prefixes: &str) -> Option<reqwest::Body> {
    let mut stream = body.into_data_stream();
    let mut prefix = Vec::new();
    let mut offset = 0;
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let chunk = stream.next().await?.ok()?;
            let end = chunk.len().min(MAX_COMMANDS + 4 - prefix.len());
            prefix.extend_from_slice(&chunk[..end]);
            match commands(&prefix, &mut offset, prefixes) {
                Some(true) => {
                    let rest = chunk.slice(end..);
                    let head = stream::iter([Ok(Bytes::from(prefix)), Ok(rest)]);
                    return Some(reqwest::Body::wrap_stream(head.chain(stream)));
                }
                Some(false) => return None,
                None if prefix.len() >= MAX_COMMANDS + 4 => return None,
                None => {}
            }
        }
    })
    .await
    .ok()
    .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packet(name: &str, new: &str) -> String {
        let payload = format!("{} {new} {name}\n", "0".repeat(40));
        format!("{:04x}{payload}", payload.len() + 4)
    }

    #[tokio::test]
    async fn validates_all_refs_even_across_frames() -> crate::db::Result<()> {
        let sha = "a".repeat(40);
        let allowed = packet("refs/heads/fix/example\0report-status side-band-64k", &sha);
        let packetized = format!("{allowed}0000PACK");
        let bytes = packetized
            .bytes()
            .map(|b| Ok::<_, std::io::Error>(Bytes::from(vec![b])))
            .collect::<Vec<_>>();
        assert!(
            checked(Body::from_stream(stream::iter(bytes)), "topic/,fix/")
                .await
                .is_some()
        );
        for branch in [
            "refs/heads/main",
            "refs/heads/fix-other/task",
            "refs/heads/release/work",
            "refs/tags/v1",
            "refs/heads/topic/../main",
            "refs/heads/topic/.a",
            "refs/heads/topic/a\0extra",
            "refs/heads/topic/a.lock",
            "refs/heads/topic/no other",
        ] {
            let body = format!("{}{}0000PACK", allowed, packet(branch, &sha));
            assert!(
                checked(Body::from(body), "topic/,fix/").await.is_none(),
                "{branch}"
            );
        }
        for invalid in [
            "0000".into(),
            "0001".into(),
            "zzzz".into(),
            allowed,
            format!(
                "{}0000",
                packet("refs/heads/topic/removed", &"0".repeat(40))
            ),
        ] {
            assert!(checked(Body::from(invalid), "topic/,fix/").await.is_none());
        }
        Ok(())
    }
}
