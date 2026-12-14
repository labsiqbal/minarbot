//! Every tracked path has a decided pull request scope: a case in the
//! `changes` job of `.github/workflows/ci.yml` that turns on only the checks
//! its files can break, or an entry in `RUNS_EVERYTHING` with the reason.

use super::Result;
use std::{fs, path::PathBuf, process::Command};

/// Paths every check may depend on: a pull request that touches one runs the
/// whole suite. Each entry names what reads the path.
const RUNS_EVERYTHING: &[(&str, &str)] = &[
    (".cargo/", "Cargo's settings for every build"),
    (".config/", "the test runner's profiles"),
    (".github/", "the workflows and the scripts they run"),
    ("Cargo.lock", "the dependencies of every crate"),
    ("Cargo.toml", "the workspace and its build profiles"),
    ("computer/", "the computer image the release tooling builds"),
    (
        "crates/shared/",
        "sources the server and the web client both include",
    ),
    ("rust-toolchain.toml", "the compiler of every build"),
    (
        "scripts/",
        "the installers the install smoke and the desktop app run",
    ),
];

fn repository() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The path patterns of the scope filter's `case` arms, without its
/// catch-all. The filter is the last `case` on the path: the ones before it
/// only add a check.
fn scoped_patterns() -> Result<Vec<String>> {
    let workflow = fs::read_to_string(repository().join(".github/workflows/ci.yml"))?;
    let (_, cases) = workflow
        .rsplit_once("case \"${path}\" in\n")
        .ok_or("Missing the scope filter's case statement")?;
    let (cases, _) = cases
        .split_once("\n                esac")
        .ok_or("Missing the end of the scope filter's case statement")?;
    let patterns: Vec<String> = cases
        .lines()
        .filter_map(|line| line.trim().strip_suffix(')'))
        .flat_map(|arm| arm.split('|'))
        .filter(|pattern| *pattern != "*")
        .map(str::to_owned)
        .collect();
    if patterns.is_empty() {
        return Err("The scope filter lists no paths".into());
    }
    Ok(patterns)
}

/// Whether a shell `case` pattern with at most one `*` matches `path`. In a
/// `case` pattern `*` also matches `/`.
fn matches(pattern: &str, path: &str) -> bool {
    match pattern.split_once('*') {
        Some((start, end)) => {
            path.len() >= start.len() + end.len() && path.starts_with(start) && path.ends_with(end)
        }
        None => pattern == path,
    }
}

#[test]
fn every_tracked_path_has_a_decided_pull_request_scope() -> Result<()> {
    let patterns = scoped_patterns()?;
    if let Some(pattern) = patterns
        .iter()
        .find(|pattern| pattern.matches('*').count() > 1)
    {
        return Err(format!(
            "Pattern {pattern} has more than one `*`: teach `matches` to read it."
        )
        .into());
    }
    let listed = Command::new("git")
        .current_dir(repository())
        .args(["ls-files", "-z"])
        .output()?;
    if !listed.status.success() {
        return Err("git ls-files failed".into());
    }
    let files = String::from_utf8(listed.stdout)?;
    let undecided: Vec<&str> = files
        .split('\0')
        .filter(|path| !path.is_empty())
        .filter(|path| !patterns.iter().any(|pattern| matches(pattern, path)))
        .filter(|path| {
            !RUNS_EVERYTHING
                .iter()
                .any(|(start, _)| path.starts_with(start))
        })
        .collect();
    assert!(
        undecided.is_empty(),
        "These paths run every CI check on a pull request because the `changes` job of \
         .github/workflows/ci.yml has no case for them. Give each a case that turns on only \
         the checks its files can break, or list it in RUNS_EVERYTHING with what reads it: \
         {undecided:?}"
    );
    Ok(())
}

#[test]
fn every_path_that_runs_everything_is_still_tracked_and_unscoped() -> Result<()> {
    let patterns = scoped_patterns()?;
    for (start, _) in RUNS_EVERYTHING {
        assert!(
            repository().join(start).exists(),
            "{start} is gone: remove it from RUNS_EVERYTHING."
        );
        assert!(
            !patterns.iter().any(|pattern| matches(pattern, start)),
            "{start} has a case in the scope filter: remove it from RUNS_EVERYTHING."
        );
    }
    Ok(())
}

#[test]
fn case_patterns_match_as_the_shell_matches_them() {
    assert!(matches("crates/web/*", "crates/web/src/a/b.rs"));
    assert!(matches("*.md", "docs/guide/testing.md"));
    assert!(matches("LICENSE", "LICENSE"));
    assert!(!matches("LICENSE", "LICENSE.txt"));
    assert!(!matches("crates/web/*", "crates/webkit/a.rs"));
    assert!(!matches("docs/*", "docs"));
}
