use super::*;
use std::collections::BTreeSet;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct ChangedPlan {
    pub docs_only: bool,
    pub build_leptos: bool,
    pub check_tauri: bool,
    pub check_android: bool,
    pub packages: BTreeSet<String>,
    pub server_filters: BTreeSet<String>,
    pub e2e_filters: BTreeSet<String>,
    pub browser_smokes: bool,
}

pub fn changed_files(root: &Path, since: &str) -> Result<Vec<String>> {
    let mut files = BTreeSet::new();
    let range = format!("{since}..HEAD");
    for args in [
        &["diff", "--name-only", &range][..],
        &["diff", "--name-only", "HEAD"][..],
        &["ls-files", "--others", "--exclude-standard"][..],
    ] {
        for line in git(root, args)?.lines() {
            let trimmed = line.trim();
            if !trimmed.is_empty() {
                files.insert(trimmed.to_owned());
            }
        }
    }
    Ok(files.into_iter().collect())
}

fn is_doc(path: &str) -> bool {
    path.starts_with("docs/") || path.starts_with("notes/") || path.ends_with(".md")
}

pub fn select_crates(files: &[String]) -> ChangedPlan {
    let mut plan = ChangedPlan::default();
    let non_docs: Vec<&str> = files
        .iter()
        .map(String::as_str)
        .filter(|p| !is_doc(p))
        .collect();
    if non_docs.is_empty() {
        plan.docs_only = true;
        return plan;
    }

    let mut full_server = false;
    for path in non_docs {
        if path.starts_with("crates/web/") || path.starts_with("app/") {
            plan.build_leptos = true;
            plan.browser_smokes = true;
        } else if path.starts_with("desktop/") {
            plan.check_tauri = true;
            plan.e2e_filters.insert("pd_rust_desktop_http".into());
            plan.browser_smokes = true;
        } else if path.starts_with("mobile/") {
            plan.check_android = true;
        } else if path.starts_with("crates/xtask/") {
            plan.packages.insert("xtask".into());
        } else if path.starts_with("crates/minarbot-launcher/") {
            plan.packages.insert("minarbot-launcher".into());
            plan.e2e_filters.insert("pr_updates".into());
            plan.browser_smokes = true;
        } else if path.starts_with("crates/minarbot-codegraph/") {
            plan.packages.insert("minarbot-codegraph".into());
        } else if path.starts_with("crates/minarbot-memory/") {
            plan.packages.insert("minarbot-memory".into());
        } else if path.starts_with("crates/minarbot-testkit/") {
            plan.packages.insert("minarbot-testkit".into());
            plan.browser_smokes = true;
        } else if path.starts_with("crates/minarbot-e2e/") {
            plan.packages.insert("minarbot-e2e".into());
            plan.browser_smokes = true;
        } else if let Some(rest) = path.strip_prefix("crates/minarbot-server/") {
            plan.packages.insert("minarbot-server".into());
            plan.browser_smokes = true;
            let mapped: &[(&str, &[&str], Option<&str>)] = &[
                (
                    "src/computer/",
                    &["computer::"],
                    Some("pd_rust_desktop_http"),
                ),
                ("src/harness/", &["harness::"], Some("fx_")),
                ("src/turns/", &["turns::"], Some("tr_")),
                ("src/hub/", &["hub::"], Some("pr_hub")),
                ("src/automation/", &["automation::"], Some("sa_")),
                ("src/updates/", &["updates::"], None),
                (
                    "src/connectors/",
                    &["connectors::", "mcp::"],
                    Some("rg_mcp"),
                ),
                ("src/mcp/", &["mcp::", "connectors::"], Some("rg_mcp")),
                ("src/files/", &["files::"], None),
            ];
            if let Some((_, s_filters, e2e)) = mapped.iter().find(|(p, _, _)| rest.starts_with(p)) {
                plan.server_filters
                    .extend(s_filters.iter().map(|s| (*s).into()));
                if let Some(filter) = e2e {
                    plan.e2e_filters.insert((*filter).into());
                }
            } else {
                full_server = true;
            }
        } else {
            for pkg in ["minarbot-server", "minarbot-launcher", "xtask"] {
                plan.packages.insert(pkg.into());
            }
            plan.browser_smokes = true;
            full_server = true;
        }
    }
    if full_server {
        plan.server_filters.clear();
    }
    plan
}

fn cargo(root: &Path, dir: &Path, args: &[&str]) -> Result<()> {
    run(Command::new("cargo")
        .current_dir(dir)
        .env("CARGO_TARGET_DIR", root.join("target"))
        .args(args))
}

fn test_e2e(root: &Path, filter: &str) -> Result<()> {
    let args = [
        "test",
        "--locked",
        "-p",
        "minarbot-e2e",
        "--test",
        "e2e",
        filter,
    ];
    cargo(root, root, &args)
}

fn clippy(root: &Path, dir: &Path, workspace: bool) -> Result<()> {
    let mut args = vec!["clippy", "--locked"];
    if workspace {
        args.push("--workspace");
    }
    args.extend(["--all-targets", "--", "-D", "warnings"]);
    cargo(root, dir, &args)
}

pub fn run_gate(root: &Path, since: &str) -> Result<()> {
    let files = changed_files(root, since)?;
    let plan = select_crates(&files);
    if plan.docs_only {
        println!("Smart gate ({since}): docs-only change; skipping code gates.");
        return Ok(());
    }
    cargo(root, root, &["fmt", "--check"])?;
    clippy(root, root, true)?;
    file_size::command(root, &[])?;
    if plan.build_leptos && root.join("crates/web/Cargo.toml").is_file() {
        leptos::build(root)?;
    }
    if plan.check_tauri && root.join("desktop/tauri/Cargo.toml").is_file() {
        let dir = root.join("desktop/tauri");
        cargo(root, &dir, &["fmt", "--check"])?;
        clippy(root, &dir, false)?;
        cargo(root, &dir, &["test", "--locked"])?;
    }
    if plan.check_android && root.join("mobile/tauri/Cargo.toml").is_file() {
        let dir = root.join("mobile/tauri");
        cargo(root, &dir, &["fmt", "--check"])?;
        cargo(root, &dir, &["check", "--locked"])?;
    }
    for pkg in &plan.packages {
        if pkg == "minarbot-server" && !plan.server_filters.is_empty() {
            for filter in &plan.server_filters {
                cargo(root, root, &["test", "--locked", "-p", pkg, filter])?;
            }
        } else if pkg == "minarbot-e2e" && !plan.e2e_filters.is_empty() {
            for filter in &plan.e2e_filters {
                test_e2e(root, filter)?;
            }
        } else {
            cargo(root, root, &["test", "--locked", "-p", pkg])?;
        }
    }
    if plan.browser_smokes {
        if !plan.build_leptos
            && root.join("crates/web/Cargo.toml").is_file()
            && leptos::require_build(&root.join("app")).is_err()
        {
            leptos::build(root)?;
        }
        let bins = "build --locked -p minarbot-server -p minarbot-testkit -p minarbot-launcher";
        cargo(root, root, &bins.split_whitespace().collect::<Vec<_>>())?;
        test_e2e(root, "browser_smokes::")?;
        if !plan.packages.contains("minarbot-e2e") {
            for filter in &plan.e2e_filters {
                test_e2e(root, filter)?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|i| (*i).to_owned()).collect()
    }

    #[test]
    fn classifies_web_server_launcher_mobile_and_docs() {
        let docs = select_crates(&s(&["docs/testing.md", "README.md"]));
        assert!(docs.docs_only && docs.packages.is_empty() && !docs.browser_smokes);

        let web = select_crates(&s(&["crates/web/src/lib.rs"]));
        assert!(!web.docs_only && web.build_leptos && web.browser_smokes);

        let srv = select_crates(&s(&["crates/minarbot-server/src/computer/desktop.rs"]));
        assert!(srv.packages.contains("minarbot-server"));
        assert!(srv.server_filters.contains("computer::") && srv.browser_smokes);

        let srv_full = select_crates(&s(&[
            "crates/minarbot-server/src/turns/mod.rs",
            "crates/minarbot-server/src/main.rs",
        ]));
        assert!(
            srv_full.packages.contains("minarbot-server") && srv_full.server_filters.is_empty()
        );

        let launcher = select_crates(&s(&["crates/minarbot-launcher/src/runtime.rs"]));
        assert!(launcher.packages.contains("minarbot-launcher") && launcher.browser_smokes);

        let mobile = select_crates(&s(&["mobile/tauri/src/lib.rs"]));
        assert!(mobile.check_android && !mobile.docs_only);
    }
}
