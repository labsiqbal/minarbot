//! Checks of the installer scripts that their own interpreters do not make.

use std::path::Path;

/// The single-quoted strings of a PowerShell script that name a variable.
/// PowerShell expands variables only in double quotes, so such a string
/// prints the variable's name instead of its value.
fn literal_variables(script: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut chars = script.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '#' => {
                for c in chars.by_ref() {
                    if c == '\n' {
                        break;
                    }
                }
            }
            '"' => {
                while let Some(c) = chars.next() {
                    match c {
                        '`' => {
                            chars.next();
                        }
                        '"' if chars.peek() == Some(&'"') => {
                            chars.next();
                        }
                        '"' => break,
                        _ => {}
                    }
                }
            }
            '\'' => {
                let mut text = String::new();
                while let Some(c) = chars.next() {
                    match c {
                        '\'' if chars.peek() == Some(&'\'') => {
                            chars.next();
                            text.push(c);
                        }
                        '\'' => break,
                        _ => text.push(c),
                    }
                }
                let names_variable = text.match_indices('$').any(|(at, _)| {
                    text[at + 1..]
                        .chars()
                        .next()
                        .is_some_and(|c| c.is_ascii_alphabetic() || matches!(c, '_' | '{' | '('))
                });
                if names_variable {
                    found.push(text);
                }
            }
            _ => {}
        }
    }
    found
}

#[test]
fn powershell_messages_expand_their_variables() -> crate::Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let script = std::fs::read_to_string(root.join("scripts/install.ps1"))?;
    assert_eq!(literal_variables(&script), Vec::<String>::new());
    assert_eq!(
        literal_variables("throw 'port $port.' # '$comment'\n\"it's $port\" -replace '(a)', '$1'"),
        ["port $port."]
    );
    Ok(())
}
