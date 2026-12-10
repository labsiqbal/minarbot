//! The release ancestry gate: the release commit holds every branch claimed
//! on a shipped issue.

use super::*;

static CLAIM: LazyLock<Regex> = LazyLock::new(|| {
    pattern(r"(?m)^Claimed by [^\r\n]+, branch ((?:mb-[a-z0-9-]+|t3)/\S+)[ \t]*\r?$")
});

/// A merged pull request: the branch head it merged and the commit that
/// merge put on the base branch.
struct Merged {
    head: String,
    commit: String,
}

/// The merged pull request from `branch`, if any.
fn merged(root: &Path, branch: &str) -> Option<Merged> {
    let report = output(
        Command::new("gh")
            .args([
                "pr",
                "list",
                "-R",
                REPOSITORY,
                "--head",
                branch,
                "--state",
                "merged",
                "--json",
                "headRefOid,mergeCommit",
            ])
            .current_dir(root),
    )
    .ok()?;
    let value: Value = serde_json::from_str(&report).ok()?;
    let sha = |value: &Value| value.as_str().filter(|sha| hex(sha, 40)).map(str::to_owned);
    Some(Merged {
        head: sha(&value[0]["headRefOid"])?,
        commit: sha(&value[0]["mergeCommit"]["oid"])?,
    })
}

/// Fails unless `commit` holds the work of `branch`. A branch merged as it is
/// stays an ancestor of the commit. A squash or rebase merge leaves the branch
/// outside the history, so the commit its pull request merged as stands for
/// it, as long as the local branch has nothing that pull request lacks.
fn shipped(
    root: &Path,
    branch: &str,
    commit: &str,
    merged: impl FnOnce(&str) -> Option<Merged>,
) -> std::result::Result<(), String> {
    let within = |tip: &str, of: &str| git(root, &["merge-base", "--is-ancestor", tip, of]).is_ok();
    let reference = format!("refs/heads/{branch}");
    let local = git(root, &["rev-parse", "--verify", "--quiet", &reference]).ok();
    if local.as_deref().is_some_and(|tip| within(tip, commit)) {
        return Ok(());
    }
    let Some(pull) = merged(branch) else {
        return Err(match local {
            Some(_) => format!(
                "{branch} is not an ancestor of {commit}. Merge the branch tip and retry."
            ),
            None => format!("branch {branch} is neither local nor the head of a merged pull request. Restore the task branch locally and retry."),
        });
    };
    if local.is_some_and(|tip| tip != pull.head && !within(&tip, &pull.head)) {
        return Err(format!(
            "{branch} has commits that its merged pull request lacks. Merge the branch tip and retry."
        ));
    }
    if !within(&pull.head, commit) && !within(&pull.commit, commit) {
        return Err(format!(
            "the pull request that merged {branch} is not in {commit}. Release from a commit that holds it."
        ));
    }
    Ok(())
}

pub(super) fn ancestry(root: &Path, issues: &[u64], commit: &str) -> Result<()> {
    if issues.is_empty() {
        eprintln!("WARNING: RELEASE ANCESTRY GATE SKIPPED. Supply --issues 30,31 for every shipped issue.");
    }
    for issue in issues {
        let report = output(Command::new("gh").args(["issue", "view", &issue.to_string(), "-R", REPOSITORY, "--json", "comments"]).current_dir(root))
            .map_err(|_| format!("Issue #{issue}: cannot read claim comments. Check gh authentication and access to {REPOSITORY}, then retry."))?;
        let value: Value = serde_json::from_str(&report)?;
        let invalid =
            || format!("Issue #{issue}: invalid comments. Fix the issue reader and retry.");
        let mut branches = Vec::new();
        for comment in value["comments"].as_array().ok_or_else(invalid)? {
            let body = comment["body"].as_str().ok_or_else(invalid)?;
            for branch in CLAIM
                .captures_iter(body)
                .map(|capture| capture.extract::<1>().1[0])
            {
                if !branches.contains(&branch) {
                    branches.push(branch);
                }
            }
        }
        if branches.is_empty() {
            return Err(format!("Issue #{issue}: no claim comment. Add \"Claimed by <agent>, branch mb-<task>/<slug>\" and retry.").into());
        }
        for branch in branches {
            shipped(root, branch, commit, |branch| merged(root, branch))
                .map_err(|error| format!("Issue #{issue}: {error}"))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn commit(root: &Path, message: &str) -> Result<String> {
        git(
            root,
            &[
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "--allow-empty",
                "-q",
                "-m",
                message,
            ],
        )?;
        git(root, &["rev-parse", "HEAD"])
    }

    /// The gate's answer for `branch`, with `pull` as its merged pull request.
    fn verdict(
        root: &Path,
        branch: &str,
        release: &str,
        pull: Option<(&str, &str)>,
    ) -> std::result::Result<(), String> {
        shipped(root, branch, release, |_| {
            pull.map(|(head, commit)| Merged {
                head: head.to_owned(),
                commit: commit.to_owned(),
            })
        })
    }

    fn refused(result: std::result::Result<(), String>, expected: &str) -> Result<()> {
        match result {
            Err(error) if error.contains(expected) => Ok(()),
            other => Err(format!("expected a refusal with {expected:?}: {other:?}").into()),
        }
    }

    #[test]
    fn a_squash_merged_branch_ships_through_the_commit_its_pull_request_merged_as() -> Result<()> {
        let scratch = Builder::new().prefix("ancestry-").tempdir()?;
        let root = scratch.path();
        git(root, &["init", "-q", "-b", "main"])?;
        let base = commit(root, "Base")?;
        git(root, &["checkout", "-q", "-b", "t3/squashed"])?;
        let head = commit(root, "Work")?;
        git(root, &["checkout", "-q", "main"])?;
        // The commit a squash merge puts on main: the branch is not its parent.
        let squash = commit(root, "Work (#1)")?;
        let pull = Some((head.as_str(), squash.as_str()));

        verdict(root, "t3/squashed", &squash, pull)?;
        refused(verdict(root, "t3/squashed", &base, pull), "is not in")?;
        refused(
            verdict(root, "t3/squashed", &squash, None),
            "is not an ancestor",
        )?;
        refused(
            verdict(root, "t3/missing", &squash, None),
            "neither local nor",
        )?;

        // A branch removed after its merge is judged by the pull request alone.
        git(root, &["branch", "-q", "-D", "t3/squashed"])?;
        verdict(root, "t3/squashed", &squash, pull)?;

        // Work added to the branch after the merge has not shipped.
        git(root, &["checkout", "-q", "-b", "t3/squashed", &head])?;
        commit(root, "Late work")?;
        git(root, &["checkout", "-q", "main"])?;
        refused(verdict(root, "t3/squashed", &squash, pull), "lacks")?;

        // A branch merged as it is needs no pull request.
        git(root, &["checkout", "-q", "-b", "t3/merged"])?;
        commit(root, "More work")?;
        git(root, &["checkout", "-q", "main"])?;
        git(root, &["merge", "-q", "--ff-only", "t3/merged"])?;
        let release = git(root, &["rev-parse", "HEAD"])?;
        verdict(root, "t3/merged", &release, None)?;
        Ok(())
    }

    #[test]
    fn claim_pattern_accepts_mb_task_prefixes_and_legacy_t3() -> Result<()> {
        fn extract(line: &str) -> Option<&str> {
            CLAIM
                .captures(line)
                .map(|capture| capture.extract::<1>().1[0])
        }
        for (line, expected) in [
            (
                "Claimed by agent, branch mb-feat/vulp-monitor",
                Some("mb-feat/vulp-monitor"),
            ),
            (
                "Claimed by agent, branch mb-fix/route-hint",
                Some("mb-fix/route-hint"),
            ),
            (
                "Claimed by agent, branch mb-chore/prefix",
                Some("mb-chore/prefix"),
            ),
            (
                "Claimed by agent, branch t3/vulp-chief-of-staff-core",
                Some("t3/vulp-chief-of-staff-core"),
            ),
            ("Claimed by agent, branch main", None),
            ("Claimed by agent, branch feature/other", None),
        ] {
            if extract(line) != expected {
                return Err(format!("unexpected capture for {line:?}: {:?}", extract(line)).into());
            }
        }
        Ok(())
    }
}
