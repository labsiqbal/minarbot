//! `cargo xtask test-seams`: keeps branches that only tests take out of the
//! code that ships. A test that takes such a branch proves a path no owner
//! runs, so the server, the launcher and the web client hold none outside
//! `#[cfg(test)]` code: no test mode flag, no option or environment variable
//! that only the test kit sets, and no behaviour that differs between debug
//! and release builds. Each file's count of such sites is listed in the
//! baseline and may only go down.
//!
//! A site is, in code that is not under a `#[cfg(test)]` attribute:
//! - an identifier named `test_*`, `*_test_*` or `*_test` that is not called
//!   as a function (a field, a variable or a parameter);
//! - a string naming a test option (`"testGateway"`), a test environment
//!   variable (`"MINARBOT_TEST_SERVER"`), a test flag (`"--test-config"`) or
//!   a test fixture (`"codex-test-gateway"`, `"test-fixture"`);
//! - `debug_assertions`.

use super::*;
use std::collections::{BTreeMap, BTreeSet};

const BASELINE: &str = "crates/xtask/test-seam-baseline.txt";
/// The code that ships.
const ROOTS: [&str; 4] = [
    "crates/minarbot-server/src",
    "crates/minarbot-launcher/src",
    "crates/web/src",
    "crates/shared",
];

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
    let (update, list) = match args {
        [] => (false, false),
        [flag] if flag == "--update" => (true, false),
        [flag] if flag == "--list" => (false, true),
        _ => return Err("Usage: cargo xtask test-seams [--update|--list]".into()),
    };
    let sites = scan(root)?;
    if list {
        for site in &sites {
            println!("{}:{}: {}", site.path, site.line, site.what);
        }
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
            report(&problems, &sites);
            return Err(
                "The baseline only goes down; remove the new test seams above first.".into(),
            );
        }
        fs::write(&baseline_path, render(&current))?;
        println!("Updated {BASELINE}.");
        return Ok(());
    }
    if problems.is_empty() {
        let total: usize = current.values().sum();
        println!("Test seams: {total} in shipped code, none new.");
        return Ok(());
    }
    report(&problems, &sites);
    Err("Test seam check failed.".into())
}

#[derive(Debug, PartialEq)]
struct Site {
    path: String,
    line: usize,
    what: String,
}

fn scan(root: &Path) -> Result<Vec<Site>> {
    let mut files = BTreeMap::new();
    for top in ROOTS {
        let listed = git(root, &["ls-files", "-z", "--", &format!("{top}/*.rs")])?;
        for path in listed.split('\0').filter(|path| !path.is_empty()) {
            files.insert(path.to_owned(), fs::read_to_string(root.join(path))?);
        }
    }
    let mut test_only = BTreeSet::new();
    for (path, text) in &files {
        test_only.extend(file_sites(path, text).1);
    }
    let mut sites = Vec::new();
    for (path, text) in &files {
        if test_only.contains(path) {
            continue;
        }
        sites.extend(file_sites(path, text).0);
    }
    Ok(sites)
}

#[derive(Clone, Debug, PartialEq)]
enum Token {
    Ident(String),
    Str(String),
    Punct(char),
}

/// Identifiers, string contents and punctuation with their line, without
/// comments, numbers and character literals.
fn tokens(text: &str) -> Vec<(Token, usize)> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let (mut i, mut line) = (0, 1);
    let at = |i: usize| chars.get(i).copied().unwrap_or('\0');
    while i < chars.len() {
        let c = chars[i];
        if c == '\n' {
            line += 1;
            i += 1;
        } else if c.is_whitespace() {
            i += 1;
        } else if c == '/' && at(i + 1) == '/' {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
        } else if c == '/' && at(i + 1) == '*' {
            let mut depth = 0;
            while i < chars.len() {
                if chars[i] == '/' && at(i + 1) == '*' {
                    depth += 1;
                    i += 2;
                } else if chars[i] == '*' && at(i + 1) == '/' {
                    depth -= 1;
                    i += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    line += usize::from(chars[i] == '\n');
                    i += 1;
                }
            }
        } else if let Some(skip) = raw_string_start(&chars, i) {
            // r"..", r#".."#, br#".."#
            let (hashes, start) = skip;
            let begin = line;
            let mut j = start;
            let mut content = String::new();
            while j < chars.len() {
                if chars[j] == '"' && (1..=hashes).all(|k| at(j + k) == '#') {
                    break;
                }
                line += usize::from(chars[j] == '\n');
                content.push(chars[j]);
                j += 1;
            }
            out.push((Token::Str(content), begin));
            i = j + 1 + hashes;
        } else if c == '"' || (c == 'b' && at(i + 1) == '"') {
            let begin = line;
            let mut j = i + if c == 'b' { 2 } else { 1 };
            let mut content = String::new();
            while j < chars.len() && chars[j] != '"' {
                if chars[j] == '\\' {
                    content.push(chars[j]);
                    j += 1;
                }
                line += usize::from(at(j) == '\n');
                content.push(at(j));
                j += 1;
            }
            out.push((Token::Str(content), begin));
            i = j + 1;
        } else if c == '\'' {
            // A character literal ('a', '\n', '\u{1F600}') or a lifetime ('a).
            if at(i + 1) == '\\' {
                let mut j = i + 2;
                while j < chars.len() && chars[j] != '\'' {
                    j += 1;
                }
                i = j + 1;
            } else if at(i + 2) == '\'' {
                i += 3;
            } else {
                i += 1;
            }
        } else if c.is_alphabetic() || c == '_' {
            let mut j = i;
            while j < chars.len() && (chars[j].is_alphanumeric() || chars[j] == '_') {
                j += 1;
            }
            out.push((Token::Ident(chars[i..j].iter().collect()), line));
            i = j;
        } else if c.is_ascii_digit() {
            while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
        } else {
            out.push((Token::Punct(c), line));
            i += 1;
        }
    }
    out
}

/// `Some((hashes, first content index))` when a raw string starts at `i`.
fn raw_string_start(chars: &[char], i: usize) -> Option<(usize, usize)> {
    let mut j = i;
    if chars.get(j) == Some(&'b') {
        j += 1;
    }
    if chars.get(j) != Some(&'r') {
        return None;
    }
    if i > 0
        && chars
            .get(i - 1)
            .is_some_and(|c| c.is_alphanumeric() || *c == '_')
    {
        return None;
    }
    j += 1;
    let mut hashes = 0;
    while chars.get(j) == Some(&'#') {
        hashes += 1;
        j += 1;
    }
    (chars.get(j) == Some(&'"')).then_some((hashes, j + 1))
}

/// The sites in one file outside `#[cfg(test)]` items, and the files of the
/// modules it declares under `#[cfg(test)]`.
fn file_sites(path: &str, text: &str) -> (Vec<Site>, Vec<String>) {
    let tokens = tokens(text);
    let mut sites = Vec::new();
    let mut test_modules = Vec::new();
    let mut i = 0;
    while i < tokens.len() {
        if let Some(end) = test_attribute(&tokens, i) {
            let (next, module) = skip_item(&tokens, end);
            if let Some((name, path_attr)) = module {
                test_modules.extend(module_files(path, &name, path_attr.as_deref()));
            }
            i = next;
            continue;
        }
        let (token, line) = &tokens[i];
        let called = matches!(tokens.get(i + 1), Some((Token::Punct('('), _)));
        let what = match token {
            Token::Ident(name) if name == "debug_assertions" => Some(name.clone()),
            Token::Ident(name) if !called && test_identifier(name) => Some(name.clone()),
            Token::Str(text) if test_string(text) => Some(format!("\"{text}\"")),
            _ => None,
        };
        if let Some(what) = what {
            sites.push(Site {
                path: path.to_owned(),
                line: *line,
                what,
            });
        }
        i += 1;
    }
    (sites, test_modules)
}

fn test_identifier(name: &str) -> bool {
    name.starts_with("test_") || name.contains("_test_") || name.ends_with("_test")
}

fn test_string(text: &str) -> bool {
    let option = text.strip_prefix("test").is_some_and(|rest| {
        rest.starts_with(|c: char| c.is_ascii_uppercase())
            && rest.chars().all(|c| c.is_ascii_alphanumeric())
    });
    option
        || text.starts_with("MINARBOT_TEST")
        || text == "MINARBOT_HARNESS_CANARY"
        || text.starts_with("--test-")
        || text.contains("-test-")
        || text.starts_with("test-") && !text.contains(' ')
}

/// The index after `#[cfg(...)]` when it names `test` (not under `not`).
fn test_attribute(tokens: &[(Token, usize)], i: usize) -> Option<usize> {
    let token = |k: usize| tokens.get(k).map(|(token, _)| token);
    if token(i) != Some(&Token::Punct('#'))
        || token(i + 1) != Some(&Token::Punct('['))
        || token(i + 2) != Some(&Token::Ident("cfg".into()))
    {
        return None;
    }
    let mut depth = 0;
    let mut names_test = false;
    let mut negated = false;
    for (k, (token, _)) in tokens.iter().enumerate().skip(i + 1) {
        match token {
            Token::Punct('[') | Token::Punct('(') => depth += 1,
            Token::Punct(']') | Token::Punct(')') => {
                depth -= 1;
                if depth == 0 {
                    return (names_test && !negated).then_some(k + 1);
                }
            }
            Token::Ident(name) if name == "test" => names_test = true,
            Token::Ident(name) if name == "not" => negated = true,
            _ => {}
        }
    }
    None
}

/// Skips one item (with its further attributes) starting at `i`. Returns the
/// index after it and, for `mod name;`, the module and its `#[path]`.
type Module = Option<(String, Option<String>)>;
fn skip_item(tokens: &[(Token, usize)], mut i: usize) -> (usize, Module) {
    let mut path_attr = None;
    while tokens.get(i).map(|(token, _)| token) == Some(&Token::Punct('#')) {
        let mut depth = 0;
        let mut k = i + 1;
        while k < tokens.len() {
            match &tokens[k].0 {
                Token::Punct('[') => depth += 1,
                Token::Punct(']') => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                Token::Str(value) if matches!(&tokens[i + 2].0, Token::Ident(name) if name == "path") =>
                {
                    path_attr = Some(value.clone());
                }
                _ => {}
            }
            k += 1;
        }
        i = k + 1;
    }
    let start = i;
    let mut depth = 0;
    while i < tokens.len() {
        match &tokens[i].0 {
            Token::Punct(';') if depth == 0 => {
                let module =
                    tokens[start..i]
                        .windows(2)
                        .find_map(|pair| match (&pair[0].0, &pair[1].0) {
                            (Token::Ident(keyword), Token::Ident(name)) if keyword == "mod" => {
                                Some((name.clone(), path_attr.clone()))
                            }
                            _ => None,
                        });
                return (i + 1, module);
            }
            Token::Punct('{') | Token::Punct('(') | Token::Punct('[') => depth += 1,
            Token::Punct('}') | Token::Punct(')') | Token::Punct(']') => {
                depth -= 1;
                if depth == 0 && tokens[i].0 == Token::Punct('}') {
                    return (i + 1, None);
                }
            }
            _ => {}
        }
        i += 1;
    }
    (i, None)
}

/// The files that may hold module `name` declared in `path`.
fn module_files(path: &str, name: &str, path_attr: Option<&str>) -> Vec<String> {
    let file = Path::new(path);
    let directory = file.parent().unwrap_or(Path::new(""));
    if let Some(relative) = path_attr {
        return vec![normalize(&directory.join(relative))];
    }
    let stem = file
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("");
    let base = if matches!(stem, "mod" | "lib" | "main") {
        directory.to_path_buf()
    } else {
        directory.join(stem)
    };
    vec![
        normalize(&base.join(format!("{name}.rs"))),
        normalize(&base.join(name).join("mod.rs")),
    ]
}

fn normalize(path: &Path) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.iter().filter_map(|part| part.to_str()) {
        match part {
            "." => {}
            ".." => {
                parts.pop();
            }
            part => parts.push(part),
        }
    }
    parts.join("/")
}

fn counts(sites: &[Site]) -> Counts {
    let mut counts = Counts::new();
    for site in sites {
        *counts.entry(site.path.clone()).or_default() += 1;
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
        "# Branches only tests take, per shipped file, written by\n\
         # `cargo xtask test-seams --update` (`--list` shows each site). Each count\n\
         # may only go down: let the test use the production path, or a seam the\n\
         # owner can configure too.\n",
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
    for path in baseline.keys() {
        if !current.contains_key(path) {
            problems.push(Problem::Stale { path: path.clone() });
        }
    }
    problems
}

fn report(problems: &[Problem], sites: &[Site]) {
    let show = |path: &str| {
        for site in sites.iter().filter(|site| site.path == path) {
            eprintln!("  {}:{}: {}", site.path, site.line, site.what);
        }
    };
    for problem in problems {
        match problem {
            Problem::New { path, count } => {
                eprintln!("{path}: {count} new test seams. Let the test use the production path:");
                show(path);
            }
            Problem::Grew { path, from, to } => {
                eprintln!("{path}: test seams grew from {from} to {to}:");
                show(path);
            }
            Problem::Stale { path } => eprintln!(
                "{path}: has fewer test seams. Run `cargo xtask test-seams --update` to lower the baseline."
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn whats(text: &str) -> Vec<String> {
        file_sites("crates/minarbot-server/src/a.rs", text)
            .0
            .into_iter()
            .map(|site| site.what)
            .collect()
    }

    #[test]
    fn finds_test_fields_options_variables_and_debug_builds() -> Result<()> {
        let text = r##"
            fn start(state: &State) {
                if state.config.harness.test_mode { return; }
                let key = config["testGateway"];
                let parent = std::env::var("MINARBOT_TEST_PARENT");
                let id = "codex-test-gateway";
                if cfg!(debug_assertions) {}
                let raw = r#"--test-config"#;
            }
        "##;
        assert_eq!(
            whats(text),
            [
                "test_mode",
                "\"testGateway\"",
                "\"MINARBOT_TEST_PARENT\"",
                "\"codex-test-gateway\"",
                "debug_assertions",
                "\"--test-config\""
            ]
        );
        Ok(())
    }

    #[test]
    fn ignores_calls_comments_prose_and_cfg_test_code() -> Result<()> {
        let text = r#"
            // state.test_mode in a comment
            /* test_mode /* nested */ test_mode */
            fn probe(pid: i32) -> bool { rustix::process::test_kill_process(pid).is_ok() }
            fn label() -> &'static str { "test the connection" }
            const C: char = '"';
            #[cfg(test)]
            fn helper() { let test_mode = true; }
            #[cfg(all(unix, test))]
            mod inline { fn f() { let _ = "MINARBOT_TEST_SERVER"; } }
            #[cfg(not(test))]
            fn shipped() { let test_mode = false; }
        "#;
        assert_eq!(whats(text), ["test_mode"]);
        Ok(())
    }

    #[test]
    fn test_modules_declared_in_a_file_are_skipped() -> Result<()> {
        let text = "#[cfg(test)]\nmod tests;\n#[cfg(test)]\n#[path = \"extra_tests.rs\"]\nmod extra;\nmod shipped;\n";
        let (sites, modules) = file_sites("crates/minarbot-server/src/data/agents.rs", text);
        assert!(sites.is_empty());
        assert_eq!(
            modules,
            [
                "crates/minarbot-server/src/data/agents/tests.rs",
                "crates/minarbot-server/src/data/agents/tests/mod.rs",
                "crates/minarbot-server/src/data/extra_tests.rs"
            ]
        );
        let (_, modules) = file_sites("crates/web/src/lib.rs", "#[cfg(test)]\nmod tests;");
        assert_eq!(
            modules,
            ["crates/web/src/tests.rs", "crates/web/src/tests/mod.rs"]
        );
        Ok(())
    }

    #[test]
    fn the_baseline_only_goes_down() -> Result<()> {
        let baseline = parse("# header\n2 a.rs\n1 b.rs\n")?;
        let current: Counts = [("a.rs".to_owned(), 3), ("c.rs".to_owned(), 1)].into();
        assert_eq!(
            check(&current, &baseline),
            [
                Problem::Grew {
                    path: "a.rs".into(),
                    from: 2,
                    to: 3
                },
                Problem::New {
                    path: "c.rs".into(),
                    count: 1
                },
                Problem::Stale {
                    path: "b.rs".into()
                },
            ]
        );
        assert_eq!(parse(&render(&current))?, current);
        Ok(())
    }
}
