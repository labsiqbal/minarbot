//! `cargo xtask string-slices`: keeps byte-index string slicing out of the web
//! client. Slicing `&text[a..b]` at a byte that is not a character boundary
//! panics, and a panic stops the client, so new text code uses the
//! char-boundary-safe helpers in `crates/web/src/text.rs`. Clippy's
//! `string_slice` lint finds every slice; each file's count is listed in the
//! baseline and may only go down.

use super::*;
use std::collections::{BTreeMap, BTreeSet};
use std::process::Stdio;

const BASELINE: &str = "crates/xtask/string-slice-baseline.txt";
/// The web client's builds: each compiles code the other leaves out.
const FEATURES: [&str; 2] = ["workspace", "hub"];

type Counts = BTreeMap<String, usize>;

#[derive(Debug, PartialEq)]
enum Problem {
    New {
        path: String,
        count: usize,
    },
    Grew {
        path: String,
        from: usize,
        to: usize,
    },
    Stale {
        path: String,
    },
}

pub fn command(root: &Path, args: &[String]) -> Result<()> {
    let update = match args {
        [] => false,
        [flag] if flag == "--update" => true,
        _ => return Err("Usage: cargo xtask string-slices [--update]".into()),
    };
    let mut sites = BTreeSet::new();
    for feature in FEATURES {
        sites.extend(lint(root, feature)?);
    }
    let current = counts(&sites);
    let baseline_path = root.join(BASELINE);
    let baseline = parse(&fs::read_to_string(&baseline_path).unwrap_or_default())?;
    let problems = check(&current, &baseline);
    if update {
        // A missing baseline is written as it stands; an existing one only goes down.
        if baseline_path.exists()
            && problems
                .iter()
                .any(|problem| !matches!(problem, Problem::Stale { .. }))
        {
            report(&problems);
            return Err("The baseline only goes down; remove the new slices above first.".into());
        }
        fs::write(&baseline_path, render(&current))?;
        println!("Updated {BASELINE}.");
        return Ok(());
    }
    if problems.is_empty() {
        let total: usize = current.values().sum();
        println!("String slices: {total} in the web client, none new.");
        return Ok(());
    }
    report(&problems);
    Err("String slice check failed.".into())
}

/// The `file:line:column` of every `clippy::string_slice` warning in the web
/// client built with `feature` for the browser.
fn lint(root: &Path, feature: &str) -> Result<BTreeSet<String>> {
    let output = Command::new("cargo")
        .current_dir(root.join("crates/web"))
        .env_remove("RUSTUP_TOOLCHAIN")
        .args([
            "clippy",
            "--locked",
            "--quiet",
            "--target",
            "wasm32-unknown-unknown",
            "--features",
            feature,
            "--message-format=json",
            "--",
            "-W",
            "clippy::string_slice",
        ])
        .stderr(Stdio::inherit())
        .output()?;
    if !output.status.success() {
        return Err(format!("cargo clippy --features {feature} failed").into());
    }
    sites(&String::from_utf8_lossy(&output.stdout))
}

fn sites(messages: &str) -> Result<BTreeSet<String>> {
    let mut sites = BTreeSet::new();
    for line in messages.lines().filter(|line| line.starts_with('{')) {
        let message: serde_json::Value = serde_json::from_str(line)?;
        if message["reason"] != "compiler-message"
            || message["message"]["code"]["code"] != "clippy::string_slice"
        {
            continue;
        }
        let spans = message["message"]["spans"].as_array();
        if let Some(span) =
            spans.and_then(|spans| spans.iter().find(|span| span["is_primary"] == true))
        {
            sites.insert(format!(
                "crates/web/{}:{}:{}",
                span["file_name"].as_str().unwrap_or_default(),
                span["line_start"],
                span["column_start"]
            ));
        }
    }
    Ok(sites)
}

fn counts(sites: &BTreeSet<String>) -> Counts {
    let mut counts = Counts::new();
    for site in sites {
        let path = site.split(':').next().unwrap_or_default();
        *counts.entry(path.to_owned()).or_default() += 1;
    }
    counts
}

fn parse(text: &str) -> Result<Counts> {
    let mut counts = Counts::new();
    for line in text
        .lines()
        .filter(|line| !line.trim().is_empty() && !line.starts_with('#'))
    {
        let (count, path) = line
            .split_once(' ')
            .ok_or_else(|| format!("Malformed {BASELINE} line: {line}"))?;
        let count = count
            .parse()
            .map_err(|_| format!("Malformed {BASELINE} line: {line}"))?;
        counts.insert(path.to_owned(), count);
    }
    Ok(counts)
}

fn render(current: &Counts) -> String {
    let mut text = String::from(
        "# Byte-index string slices (clippy::string_slice) per web client file, written by\n\
         # `cargo xtask string-slices --update`. Each count may only go down: slice text\n\
         # with the char-boundary-safe helpers in crates/web/src/text.rs.\n",
    );
    for (path, count) in current {
        text.push_str(&format!("{count} {path}\n"));
    }
    text
}

fn check(current: &Counts, baseline: &Counts) -> Vec<Problem> {
    let mut problems = Vec::new();
    for (path, &count) in current {
        match baseline.get(path) {
            None => problems.push(Problem::New {
                path: path.clone(),
                count,
            }),
            Some(&from) if count > from => problems.push(Problem::Grew {
                path: path.clone(),
                from,
                to: count,
            }),
            Some(&from) if count < from => problems.push(Problem::Stale { path: path.clone() }),
            Some(_) => {}
        }
    }
    for path in baseline.keys().filter(|path| !current.contains_key(*path)) {
        problems.push(Problem::Stale { path: path.clone() });
    }
    problems
}

fn report(problems: &[Problem]) {
    for problem in problems {
        match problem {
            Problem::New { path, count } => eprintln!(
                "{path}: {count} new byte-index string slice{}. Use the helpers in crates/web/src/text.rs, or str::get, char_indices or floor_char_boundary.",
                if *count == 1 { "" } else { "s" }
            ),
            Problem::Grew { path, from, to } => eprintln!(
                "{path}: byte-index string slices grew from {from} to {to}. Use the helpers in crates/web/src/text.rs, or str::get, char_indices or floor_char_boundary."
            ),
            Problem::Stale { path } => eprintln!(
                "{path}: has fewer string slices. Run `cargo xtask string-slices --update` to lower the baseline."
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn counts_of(entries: &[(&str, usize)]) -> Counts {
        entries
            .iter()
            .map(|(path, count)| ((*path).to_owned(), *count))
            .collect()
    }

    #[test]
    fn warnings_count_once_per_site_and_file() -> Result<()> {
        let warning = |file: &str, line: u32, code: &str| {
            serde_json::json!({
                "reason": "compiler-message",
                "message": {
                    "code": {"code": code},
                    "spans": [
                        {"file_name": "src/other.rs", "line_start": 1, "column_start": 1, "is_primary": false},
                        {"file_name": file, "line_start": line, "column_start": 9, "is_primary": true}
                    ]
                }
            })
            .to_string()
        };
        let messages = [
            warning("src/a.rs", 3, "clippy::string_slice"),
            warning("src/a.rs", 3, "clippy::string_slice"),
            warning("src/a.rs", 7, "clippy::string_slice"),
            warning("src/b.rs", 2, "clippy::string_slice"),
            warning("src/b.rs", 5, "clippy::needless_return"),
            r#"{"reason":"build-finished","success":true}"#.to_owned(),
        ]
        .join("\n");
        let found = sites(&messages)?;
        assert_eq!(
            counts(&found),
            counts_of(&[("crates/web/src/a.rs", 2), ("crates/web/src/b.rs", 1)])
        );
        Ok(())
    }

    #[test]
    fn new_and_growing_slices_fail_and_fewer_ask_for_an_update() -> Result<()> {
        let current = counts_of(&[
            ("same.rs", 2),
            ("grew.rs", 4),
            ("fewer.rs", 1),
            ("new.rs", 1),
        ]);
        let baseline = counts_of(&[
            ("same.rs", 2),
            ("grew.rs", 3),
            ("fewer.rs", 2),
            ("gone.rs", 5),
        ]);
        assert_eq!(
            check(&current, &baseline),
            vec![
                Problem::Stale {
                    path: "fewer.rs".into()
                },
                Problem::Grew {
                    path: "grew.rs".into(),
                    from: 3,
                    to: 4
                },
                Problem::New {
                    path: "new.rs".into(),
                    count: 1
                },
                Problem::Stale {
                    path: "gone.rs".into()
                },
            ]
        );
        Ok(())
    }

    #[test]
    fn the_baseline_round_trips() -> Result<()> {
        let current = counts_of(&[("crates/web/src/a.rs", 3), ("crates/web/src/b/c.rs", 1)]);
        assert_eq!(parse(&render(&current))?, current);
        assert!(parse("3").is_err());
        Ok(())
    }
}
