use super::Result;
use crate::web::Failure;

pub(super) fn shell_command(command: &str) -> Result<String> {
    let wrapper =
        regex::Regex::new(r#"^(?:/(?:usr/)?bin/)?(?:bash|sh|zsh)\s+-[^\s]+\s+['"]([\s\S]*)['"]$"#)
            .map_err(|_| Failure::storage())?;
    Ok(wrapper
        .captures(command.trim())
        .and_then(|c| c.get(1))
        .map(|m| m.as_str())
        .unwrap_or(command.trim())
        .to_owned())
}

pub fn check_command(command: &str) -> Result<bool> {
    Ok(regex::Regex::new(r"(?:^|[;&|])\s*(?:(?:npm|pnpm|yarn|bun)\s+(?:run\s+)?(?:test(?::[\w-]+)?|build|lint|check)|pytest|vitest|jest|node\s+(?:(?:--[^\s]+\s+)*--test\b|[\w./-]+\.(?:test|spec)\.[cm]?js\b)|cargo\s+(?:test|check|build)|go\s+(?:test|build)|python3?\s+-m\s+(?:unittest|pytest)|make\s+(?:test|check|build))\b").map_err(|_|Failure::storage())?.is_match(&shell_command(command)?))
}

/// Whether `command` changes files or workspace/project state (as opposed to
/// reading, inspecting, searching or running checks).
pub fn mutating_command(command: &str) -> Result<bool> {
    let inner = shell_command(command)?;
    if inner.is_empty() {
        return Ok(false);
    }
    if has_file_redirect(&inner) {
        return Ok(true);
    }
    for segment in split_shell_segments(&inner) {
        if segment_mutates(&segment) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn has_file_redirect(cmd: &str) -> bool {
    let bytes = cmd.as_bytes();
    let mut i = 0;
    let mut in_single = false;
    let mut in_double = false;
    let mut bracket_depth = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if in_single {
            if b == b'\'' {
                in_single = false;
            }
            i += 1;
            continue;
        }
        if in_double {
            if b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == b'"' {
                in_double = false;
            }
            i += 1;
            continue;
        }
        if b == b'\\' && i + 1 < bytes.len() {
            i += 2;
            continue;
        }
        if b == b'\'' {
            in_single = true;
            i += 1;
            continue;
        }
        if b == b'"' {
            in_double = true;
            i += 1;
            continue;
        }
        if b == b'[' && i + 1 < bytes.len() && bytes[i + 1] == b'[' {
            bracket_depth += 1;
            i += 2;
            continue;
        }
        if b == b']' && i + 1 < bytes.len() && bytes[i + 1] == b']' && bracket_depth > 0 {
            bracket_depth -= 1;
            i += 2;
            continue;
        }
        if b == b'>' && bracket_depth == 0 {
            i += 1;
            if i < bytes.len() && bytes[i] == b'>' {
                i += 1;
            }
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < bytes.len() && bytes[i] == b'&' {
                // fd duplication or close (e.g. 2>&1, >&2, >&-)
                i += 1;
                continue;
            }
            let start = i;
            let mut target = String::new();
            let mut q: Option<u8> = None;
            while i < bytes.len() {
                let c = bytes[i];
                if let Some(quote) = q {
                    if c == quote {
                        q = None;
                    } else {
                        target.push(c as char);
                    }
                    i += 1;
                    continue;
                }
                if c == b'\'' || c == b'"' {
                    q = Some(c);
                    i += 1;
                    continue;
                }
                if c.is_ascii_whitespace() || matches!(c, b';' | b'|' | b'&' | b'(' | b')' | b'\n')
                {
                    break;
                }
                target.push(c as char);
                i += 1;
            }
            if i > start
                && !target.is_empty()
                && !matches!(target.as_str(), "/dev/null" | "/dev/stdout" | "/dev/stderr")
            {
                return true;
            }
            continue;
        }
        i += 1;
    }
    false
}

fn split_shell_segments(cmd: &str) -> Vec<String> {
    let mut segments = Vec::new();
    let mut current = String::new();
    let mut chars = cmd.chars().peekable();
    let mut in_single = false;
    let mut in_double = false;
    while let Some(ch) = chars.next() {
        if in_single {
            if ch == '\'' {
                in_single = false;
            }
            current.push(ch);
            continue;
        }
        if in_double {
            if ch == '\\' {
                current.push(ch);
                if let Some(next) = chars.next() {
                    current.push(next);
                }
                continue;
            }
            if ch == '"' {
                in_double = false;
            }
            current.push(ch);
            continue;
        }
        if ch == '\\' {
            current.push(ch);
            if let Some(next) = chars.next() {
                current.push(next);
            }
            continue;
        }
        if ch == '\'' {
            in_single = true;
            current.push(ch);
            continue;
        }
        if ch == '"' {
            in_double = true;
            current.push(ch);
            continue;
        }
        if matches!(ch, ';' | '|' | '&' | '\n') {
            if (ch == '|' || ch == '&') && chars.peek() == Some(&ch) {
                chars.next();
            }
            let trimmed = current.trim();
            if !trimmed.is_empty() {
                segments.push(trimmed.to_owned());
            }
            current.clear();
            continue;
        }
        current.push(ch);
    }
    let trimmed = current.trim();
    if !trimmed.is_empty() {
        segments.push(trimmed.to_owned());
    }
    segments
}

fn tokenize_segment(segment: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut chars = segment.chars().peekable();
    let mut in_single = false;
    let mut in_double = false;
    while let Some(ch) = chars.next() {
        if in_single {
            if ch == '\'' {
                in_single = false;
            } else {
                current.push(ch);
            }
            continue;
        }
        if in_double {
            if ch == '\\' {
                if let Some(next) = chars.next() {
                    current.push(next);
                }
                continue;
            }
            if ch == '"' {
                in_double = false;
            } else {
                current.push(ch);
            }
            continue;
        }
        if ch == '\\' {
            if let Some(next) = chars.next() {
                current.push(next);
            }
            continue;
        }
        if ch == '\'' {
            in_single = true;
            continue;
        }
        if ch == '"' {
            in_double = true;
            continue;
        }
        if ch.is_whitespace() || matches!(ch, '(' | ')' | '{' | '}') {
            if !current.is_empty() {
                tokens.push(std::mem::take(&mut current));
            }
            continue;
        }
        current.push(ch);
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

fn is_env_assignment(token: &str) -> bool {
    let Some((name, _)) = token.split_once('=') else {
        return false;
    };
    !name.is_empty()
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && !name.as_bytes()[0].is_ascii_digit()
}

fn segment_mutates(segment: &str) -> bool {
    let tokens = tokenize_segment(segment);
    let mut idx = 0;
    while idx < tokens.len() {
        let token = tokens[idx].as_str();
        if is_env_assignment(token) {
            idx += 1;
            continue;
        }
        let base = token.rsplit('/').next().unwrap_or(token);
        match base {
            "env" | "command" | "sudo" | "time" | "nice" | "nohup" => {
                idx += 1;
                while idx < tokens.len()
                    && (tokens[idx].starts_with('-') || is_env_assignment(&tokens[idx]))
                {
                    idx += 1;
                }
            }
            "timeout" => {
                idx += 1;
                while idx < tokens.len() && tokens[idx].starts_with('-') {
                    idx += 1;
                }
                if idx < tokens.len() {
                    idx += 1;
                }
            }
            _ => break,
        }
    }
    if idx >= tokens.len() {
        return false;
    }
    let cmd = tokens[idx].rsplit('/').next().unwrap_or(&tokens[idx]);
    let args = &tokens[idx + 1..];
    match cmd {
        "cp" | "mv" | "rm" | "rmdir" | "mkdir" | "touch" | "ln" | "chmod" | "chown" | "install"
        | "patch" | "truncate" | "dd" | "unzip" => true,
        "tee" => {
            let mut after_sep = false;
            args.iter().any(|arg| {
                if !after_sep && arg == "--" {
                    after_sep = true;
                    return false;
                }
                (after_sep || !arg.starts_with('-')) && arg != "/dev/null" && arg != "-"
            })
        }
        "sed" => args.iter().any(|arg| {
            arg == "-i"
                || arg == "--in-place"
                || arg.starts_with("--in-place=")
                || (arg.starts_with("-i") && arg.len() > 2)
        }),
        "perl" => args
            .iter()
            .any(|arg| arg.starts_with('-') && !arg.starts_with("--") && arg[1..].contains('i')),
        "tar" => args.iter().enumerate().any(|(pos, arg)| {
            arg == "--extract"
                || (arg.starts_with('-') && !arg.starts_with("--") && arg[1..].contains('x'))
                || (pos == 0 && !arg.starts_with('-') && arg.starts_with('x'))
        }),
        "curl" => {
            let mut i = 0;
            while i < args.len() {
                let arg = args[i].as_str();
                if arg == "-O" || arg == "--remote-name" {
                    return true;
                }
                if arg == "-o" || arg == "--output" {
                    if let Some(target) = args.get(i + 1) {
                        if target != "/dev/null" {
                            return true;
                        }
                    }
                    i += 2;
                    continue;
                }
                if let Some(target) = arg
                    .strip_prefix("--output=")
                    .or_else(|| arg.strip_prefix("-o"))
                {
                    if !target.is_empty() && target != "/dev/null" {
                        return true;
                    }
                }
                i += 1;
            }
            false
        }
        "wget" => {
            let mut stdout_or_spider = false;
            let mut i = 0;
            while i < args.len() {
                let arg = args[i].as_str();
                if arg == "--spider" || arg == "-O-" || arg == "-qO-" {
                    stdout_or_spider = true;
                } else if (arg == "-O" || arg == "--output-document")
                    && args.get(i + 1).is_some_and(|v| v == "-")
                {
                    stdout_or_spider = true;
                    i += 1;
                }
                i += 1;
            }
            !stdout_or_spider
        }
        "git" => git_subcommand_mutates(args),
        "npm" | "pnpm" | "yarn" | "bun" => first_non_flag(args).is_some_and(|sub| {
            matches!(
                sub,
                "install"
                    | "i"
                    | "ci"
                    | "add"
                    | "remove"
                    | "rm"
                    | "uninstall"
                    | "update"
                    | "upgrade"
                    | "init"
            )
        }),
        "cargo" => first_non_flag(args).is_some_and(|sub| {
            matches!(
                sub,
                "add" | "remove" | "update" | "install" | "uninstall" | "init" | "new" | "fix"
            ) || (sub == "fmt" && !args.iter().any(|a| a == "--check"))
        }),
        "pip" | "pip3" => {
            first_non_flag(args).is_some_and(|sub| matches!(sub, "install" | "uninstall"))
        }
        "uv" => match first_non_flag_pos(args) {
            Some((_, "add" | "remove" | "sync" | "init")) => true,
            Some((pos, "pip")) => first_non_flag(&args[pos + 1..])
                .is_some_and(|sub| matches!(sub, "install" | "uninstall" | "sync")),
            _ => false,
        },
        "apt" | "apt-get" | "brew" => first_non_flag(args).is_some_and(|sub| {
            matches!(
                sub,
                "install" | "remove" | "purge" | "upgrade" | "uninstall" | "reinstall"
            )
        }),
        _ => false,
    }
}

fn first_non_flag(args: &[String]) -> Option<&str> {
    first_non_flag_pos(args).map(|(_, arg)| arg)
}

fn first_non_flag_pos(args: &[String]) -> Option<(usize, &str)> {
    args.iter()
        .enumerate()
        .find(|(_, arg)| !arg.starts_with('-'))
        .map(|(idx, arg)| (idx, arg.as_str()))
}

fn git_subcommand_mutates(args: &[String]) -> bool {
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if matches!(arg, "-C" | "-c" | "--git-dir" | "--work-tree") {
            i += 2;
            continue;
        }
        if arg.starts_with('-') {
            i += 1;
            continue;
        }
        return match arg {
            "stash" => !args
                .get(i + 1)
                .is_some_and(|next| matches!(next.as_str(), "list" | "show")),
            "commit" | "add" | "rm" | "mv" | "checkout" | "switch" | "merge" | "rebase"
            | "cherry-pick" | "reset" | "revert" | "apply" | "am" | "init" | "clone" | "pull"
            | "push" => true,
            _ => false,
        };
    }
    false
}
