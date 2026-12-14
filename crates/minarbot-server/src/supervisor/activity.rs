//! What the server was doing when a panic happened, and the hook that logs it.

use axum::http::{Method, Uri};
#[cfg(not(test))]
use std::io::Write;
use std::{fmt, panic::PanicHookInfo};

tokio::task_local! {
    /// Set while a task, service or request runs, so the panic hook can name it.
    pub(super) static ACTIVITY: Activity;
}

pub(crate) enum Activity {
    /// A task, and the item it works on.
    Task(&'static str, Option<String>),
    /// A request: its method and URI. Only the path is ever logged.
    Request(Method, Uri),
}

impl fmt::Display for Activity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Task(name, None) => write!(f, "running {name}"),
            Self::Task(name, Some(item)) => write!(f, "running {name} {item}"),
            Self::Request(method, uri) => {
                write!(f, "answering {method} ")?;
                path(f, uri.path())
            }
        }
    }
}

/// Writes a request path with every segment that may name a record or carry
/// a token (anything but a short lowercase word) replaced by `{}`.
fn path(f: &mut fmt::Formatter<'_>, path: &str) -> fmt::Result {
    if path == "/" {
        return f.write_str("/");
    }
    for segment in path.split('/').skip(1) {
        let word = !segment.is_empty()
            && segment.len() <= 32
            && segment
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte == b'-' || byte == b'.');
        if word {
            write!(f, "/{segment}")?;
        } else {
            f.write_str("/{}")?;
        }
    }
    Ok(())
}

/// Replaces the default panic message with one line that says what panicked,
/// where, and what the server was doing. Each panic is logged here once.
pub(crate) fn install_hook() {
    std::panic::set_hook(Box::new(|info| {
        let line = report(info);
        // Writing to stderr must not panic inside the hook. Tests print
        // through the harness, which shows a test's output when it fails.
        #[cfg(not(test))]
        let _ = writeln!(std::io::stderr(), "{line}");
        #[cfg(test)]
        {
            eprintln!("{line}");
            super::tests::record(line);
        }
    }));
}

pub(super) fn report(info: &PanicHookInfo<'_>) -> String {
    let payload = info.payload();
    let message = payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("panic without a message");
    let location = info
        .location()
        .map(|at| format!("{}:{}:{}", at.file(), at.line(), at.column()))
        .unwrap_or_else(|| "an unknown place".to_owned());
    let doing = ACTIVITY.try_with(ToString::to_string).unwrap_or_else(|_| {
        let thread = std::thread::current();
        format!(
            "running thread {}",
            thread.name().unwrap_or("without a name")
        )
    });
    let mut line = format!("Minarbot: panic while {doing} at {location}: {message}");
    let backtrace = std::backtrace::Backtrace::capture();
    if backtrace.status() == std::backtrace::BacktraceStatus::Captured {
        line.push_str(&format!("\n{backtrace}"));
    }
    line
}
