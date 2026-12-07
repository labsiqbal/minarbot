use std::cmp::Ordering;

pub(super) fn terminal(status: &str) -> bool {
    matches!(status, "done" | "rolled-back" | "failed")
}

pub(super) fn valid_id(id: &str) -> bool {
    (1..=36).contains(&id.len())
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

pub(super) fn reconnecting(message: &str) -> bool {
    message.starts_with("Minarbot connection lost.")
        || message.starts_with("Minarbot is restarting.")
}

fn parse_version(value: &str) -> Option<([u64; 3], Option<&str>)> {
    let (base, pre) = match value.split_once('-') {
        Some((base, suffix)) if !suffix.is_empty() => (base, Some(suffix)),
        Some(_) => return None,
        None => (value, None),
    };
    let parts: [&str; 3] = base.split('.').collect::<Vec<_>>().try_into().ok()?;
    if parts
        .iter()
        .any(|part| part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()))
    {
        return None;
    }
    Some((
        [
            parts[0].parse().ok()?,
            parts[1].parse().ok()?,
            parts[2].parse().ok()?,
        ],
        pre,
    ))
}

fn nightly_newer(candidate: &str, current: &str) -> bool {
    let (Some(cand_rest), Some(curr_rest)) = (
        candidate.strip_prefix("nightly."),
        current.strip_prefix("nightly."),
    ) else {
        return false;
    };
    let cand_parts: Vec<&str> = cand_rest.split('.').collect();
    let curr_parts: Vec<&str> = curr_rest.split('.').collect();
    for (a, b) in cand_parts.iter().zip(curr_parts.iter()) {
        let ord = match (a.parse::<u64>(), b.parse::<u64>()) {
            (Ok(an), Ok(bn)) => an.cmp(&bn),
            _ => a.cmp(b),
        };
        if ord != Ordering::Equal {
            return ord == Ordering::Greater;
        }
    }
    cand_parts.len() > curr_parts.len()
}

pub(super) fn newer(candidate: &str, current: &str) -> bool {
    let (Some((cand_core, cand_pre)), Some((curr_core, curr_pre))) =
        (parse_version(candidate), parse_version(current))
    else {
        return false;
    };
    if cand_core != curr_core {
        return cand_core > curr_core;
    }
    match (cand_pre, curr_pre) {
        (None, Some(_)) => true,
        (Some(_), None) | (None, None) => false,
        (Some(cp), Some(curp)) => nightly_newer(cp, curp),
    }
}
