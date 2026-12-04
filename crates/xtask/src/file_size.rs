//! `cargo xtask file-size`: keeps tracked Rust files small enough for an agent
//! to read and edit in one pass. A file over `LIMIT` lines must be listed in the
//! baseline, and a listed file may only shrink.

use super::*;
use std::collections::BTreeMap;

pub const LIMIT: usize = 800;
const BASELINE: &str = "crates/xtask/file-size-baseline.txt";

type Sizes = BTreeMap<String, usize>;

#[derive(Debug, PartialEq)]
enum Problem {
    New {
        path: String,
        lines: usize,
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
        _ => return Err("Usage: cargo xtask file-size [--update]".into()),
    };
    let current = tracked(root)?;
    let baseline_path = root.join(BASELINE);
    let baseline = parse(&fs::read_to_string(&baseline_path).unwrap_or_default())?;
    let problems = check(&current, &baseline);
    let blocking: Vec<_> = problems
        .iter()
        .filter(|problem| !matches!(problem, Problem::Stale { .. }))
        .collect();
    if update {
        if !blocking.is_empty() {
            report(&problems);
            return Err("The baseline only shrinks; split the files above first.".into());
        }
        fs::write(&baseline_path, render(&current))?;
        println!("Updated {BASELINE}.");
        return Ok(());
    }
    if problems.is_empty() {
        println!(
            "File size: every tracked Rust file is at most {LIMIT} lines or within its baseline."
        );
        return Ok(());
    }
    report(&problems);
    Err("File size check failed.".into())
}

fn tracked(root: &Path) -> Result<Sizes> {
    let mut sizes = Sizes::new();
    for path in git(root, &["ls-files", "-z", "--", "*.rs"])?.split('\0') {
        if path.is_empty() {
            continue;
        }
        let text = fs::read_to_string(root.join(path))?;
        sizes.insert(path.to_owned(), text.lines().count());
    }
    Ok(sizes)
}

fn parse(text: &str) -> Result<Sizes> {
    let mut sizes = Sizes::new();
    for line in text
        .lines()
        .filter(|line| !line.trim().is_empty() && !line.starts_with('#'))
    {
        let (lines, path) = line
            .split_once(' ')
            .ok_or_else(|| format!("Malformed {BASELINE} line: {line}"))?;
        let lines = lines
            .parse()
            .map_err(|_| format!("Malformed {BASELINE} line: {line}"))?;
        sizes.insert(path.to_owned(), lines);
    }
    Ok(sizes)
}

fn render(current: &Sizes) -> String {
    let mut text = format!(
        "# Rust files over {LIMIT} lines, written by `cargo xtask file-size --update`.\n\
         # Each count may only go down. Split a file by responsibility to remove it.\n"
    );
    for (path, lines) in current.iter().filter(|(_, lines)| **lines > LIMIT) {
        text.push_str(&format!("{lines} {path}\n"));
    }
    text
}

fn check(current: &Sizes, baseline: &Sizes) -> Vec<Problem> {
    let mut problems = Vec::new();
    for (path, &lines) in current.iter().filter(|(_, lines)| **lines > LIMIT) {
        match baseline.get(path) {
            None => problems.push(Problem::New {
                path: path.clone(),
                lines,
            }),
            Some(&from) if lines > from => problems.push(Problem::Grew {
                path: path.clone(),
                from,
                to: lines,
            }),
            Some(&from) if lines < from => problems.push(Problem::Stale { path: path.clone() }),
            Some(_) => {}
        }
    }
    for path in baseline.keys() {
        if current.get(path).is_none_or(|lines| *lines <= LIMIT) {
            problems.push(Problem::Stale { path: path.clone() });
        }
    }
    problems
}

fn report(problems: &[Problem]) {
    for problem in problems {
        match problem {
            Problem::New { path, lines } => eprintln!(
                "{path}: {lines} lines, over the {LIMIT}-line limit. Split it by responsibility into a module folder."
            ),
            Problem::Grew { path, from, to } => eprintln!(
                "{path}: grew from {from} to {to} lines. Files over {LIMIT} lines may only shrink; move the new code into its own module."
            ),
            Problem::Stale { path } => eprintln!(
                "{path}: shrank or is gone. Run `cargo xtask file-size --update` to lower the baseline."
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sizes(entries: &[(&str, usize)]) -> Sizes {
        entries
            .iter()
            .map(|(path, lines)| ((*path).to_owned(), *lines))
            .collect()
    }

    #[test]
    fn files_within_the_limit_or_their_baseline_pass() -> Result<()> {
        let current = sizes(&[("a.rs", LIMIT), ("big.rs", 1200)]);
        let baseline = sizes(&[("big.rs", 1200)]);
        assert_eq!(check(&current, &baseline), Vec::new());
        Ok(())
    }

    #[test]
    fn new_large_files_and_growth_fail_and_shrinking_asks_for_an_update() -> Result<()> {
        let current = sizes(&[
            ("new.rs", LIMIT + 1),
            ("grew.rs", 1300),
            ("shrank.rs", 900),
            ("split.rs", 200),
        ]);
        let baseline = sizes(&[
            ("grew.rs", 1200),
            ("shrank.rs", 1000),
            ("split.rs", 2000),
            ("gone.rs", 1500),
        ]);
        assert_eq!(
            check(&current, &baseline),
            vec![
                Problem::Grew {
                    path: "grew.rs".into(),
                    from: 1200,
                    to: 1300
                },
                Problem::New {
                    path: "new.rs".into(),
                    lines: LIMIT + 1
                },
                Problem::Stale {
                    path: "shrank.rs".into()
                },
                Problem::Stale {
                    path: "gone.rs".into()
                },
                Problem::Stale {
                    path: "split.rs".into()
                },
            ]
        );
        Ok(())
    }

    #[test]
    fn the_baseline_round_trips_and_lists_only_files_over_the_limit() -> Result<()> {
        let current = sizes(&[("small.rs", 10), ("big.rs", 1200), ("b/huge.rs", 3000)]);
        let parsed = parse(&render(&current))?;
        assert_eq!(parsed, sizes(&[("big.rs", 1200), ("b/huge.rs", 3000)]));
        assert!(parse("12").is_err());
        Ok(())
    }
}
