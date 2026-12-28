//! The broker talks to one repository. No host git configuration, arbitrary
//! URLs, merge, workflow dispatch, or credentials enter the agent's context.
use super::*;
use crate::computer::dev::git;
use reqwest::{Client, StatusCode};
use std::time::Duration;

#[cfg(test)]
mod tests;

pub(crate) fn repository(repo: &str) -> bool {
    let Some((owner, name)) = repo.split_once('/') else {
        return false;
    };
    (1..=39).contains(&owner.len())
        && (1..=100).contains(&name.len())
        && !owner.starts_with('-')
        && !owner.ends_with('-')
        && owner
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-')
        && !name.starts_with('.')
        && !name.ends_with(".git")
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
}

pub(crate) fn branch(name: &str) -> bool {
    (1..=180).contains(&name.len())
        && !name.starts_with('-')
        && !name.contains("..")
        && name.split('/').all(|s| {
            !s.is_empty()
                && !s.starts_with('.')
                && !s.ends_with('.')
                && !s.ends_with(".lock")
                && s.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
        })
}

pub(super) fn prefixes(input: &str) -> Result<String> {
    let prefixes: Vec<_> = input.split(',').map(str::trim).collect();
    if prefixes.len() > 8
        || prefixes
            .iter()
            .any(|prefix| prefix.len() > 100 || !prefix.strip_suffix('/').is_some_and(branch))
    {
        return Err(error(400, "Use up to eight comma-separated branch prefixes ending in /, such as agents/ or feature/."));
    }
    Ok(prefixes.join(","))
}

pub(crate) fn work_branch(prefixes: &str, name: &str) -> bool {
    branch(name)
        && prefixes
            .split(',')
            .any(|p| p.ends_with('/') && name.starts_with(p))
}

pub(crate) fn sha(value: &str) -> bool {
    value.len() == 40
        && value.bytes().all(|c| c.is_ascii_hexdigit())
        && value.bytes().any(|c| c != b'0')
}

/// Classic account tokens are deliberately not accepted. A token prefix
/// identifies its type, not the repositories selected by its owner.
pub(crate) fn token(state: &AppState, db: &Connection, project: &str) -> Result<Option<String>> {
    let values = all(
        db,
        "SELECT name,ciphertext FROM project_environment
        WHERE project=? AND name IN ('GITHUB_TOKEN','GH_TOKEN')",
        [project],
    )?;
    let [row] = values.as_slice() else {
        return Ok(None);
    };
    let value = environment::decrypt(state, row, project)?;
    Ok((value.starts_with("github_pat_")
        && value.len() > 20
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_'))
    .then_some(value))
}

async fn send(request: reqwest::RequestBuilder, token: &str) -> Result<Value> {
    let unavailable = || {
        error(
            502,
            "GitHub is unavailable. Check the pull request before retrying.",
        )
    };
    let mut response = request
        .bearer_auth(token)
        .header("Accept", "application/vnd.github+json")
        .header("User-Agent", "Minarbot")
        .send()
        .await
        .map_err(|_| unavailable())?;
    match response.status() {
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
            return Err(error(
                403,
                "Check the project token's repository and permissions.",
            ))
        }
        StatusCode::NOT_FOUND => {
            return Err(error(
                404,
                "GitHub could not find this repository, branch or pull request.",
            ))
        }
        StatusCode::UNPROCESSABLE_ENTITY => {
            return Err(error(
                409,
                "Check whether this branch has changes and an open pull request.",
            ))
        }
        s if !s.is_success() => return Err(unavailable()),
        _ => {}
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| unavailable())? {
        if bytes.len() + chunk.len() > 1024 * 1024 {
            return Err(error(413, "GitHub response exceeds 1 MiB."));
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| unavailable())
}

pub(super) async fn request(
    grant: &Access,
    token: &str,
    name: &str,
    args: &Value,
) -> Result<Value> {
    let client = git::client()
        .timeout(Duration::from_secs(25))
        .build()
        .map_err(|_| Failure::storage())?;
    call(&client, "https://api.github.com", grant, token, name, args).await
}

async fn call(
    client: &Client,
    api: &str,
    grant: &Access,
    token: &str,
    name: &str,
    args: &Value,
) -> Result<Value> {
    let repo = &grant.repo;
    let endpoint = format!("{api}/repos/{repo}");
    let open = name == "github_open_pr";
    let result = if open {
        if !grant.write
            || !closed(args, &["branch", "sha", "title", "body"])
            || !work_branch(&grant.prefixes, string(args, "branch"))
            || !sha(string(args, "sha"))
        {
            return Err(error(
                403,
                "Use a task branch and the full commit SHA you pushed.",
            ));
        }
        let branch = string(args, "branch");
        let title = field(args, "title", 200)?;
        let body = field(args, "body", 8000)?;
        if title.contains(['\r', '\n']) {
            return Err(error(400, "Use a one-line title."));
        }
        let head = send(
            client.get(format!("{endpoint}/git/ref/heads/{branch}")),
            token,
        )
        .await?;
        if head["object"]["sha"] != args["sha"] || head["ref"] != format!("refs/heads/{branch}") {
            return Err(error(
                409,
                "The branch has changed. Check the current commit before opening a pull request.",
            ));
        }
        send(
            client.post(format!("{endpoint}/pulls")).json(&json!({
                "head":branch,"base":grant.base,"title":title,"body":body,"draft":true
            })),
            token,
        )
        .await?
    } else {
        if name != "github_read_pr"
            || !grant.read
            || !closed(args, &["number", "checks"])
            || !integer(&args["number"], 1, i64::from(i32::MAX))
            || args.get("checks").is_some_and(|v| !v.is_boolean())
        {
            return Err(error(400, "Use a pull request number in this project."));
        }
        let number = &args["number"];
        send(client.get(format!("{endpoint}/pulls/{number}")), token).await?
    };
    let number = result["number"]
        .as_i64()
        .filter(|n| *n > 0)
        .ok_or_else(|| error(502, "Missing pull request number."))?;
    let head = string(&result["head"], "sha");
    if !sha(head)
        || !string(&result["base"]["repo"], "full_name").eq_ignore_ascii_case(repo)
        || (!open && args["number"] != number)
    {
        return Err(error(502, "Could not verify the returned pull request."));
    }
    let mut response = json!({
        "repository":repo,"number":number,"url":format!("https://github.com/{repo}/pull/{number}"),
        "state":result["state"],"draft":result["draft"],"merged":result["merged"],
        "base":result["base"]["ref"],"baseSha":result["base"]["sha"],
        "head":result["head"]["ref"],"headSha":head,"headRepository":result["head"]["repo"]["full_name"],
        "title":string(&result,"title").chars().take(256).collect::<String>(),
        "body":string(&result,"body").chars().take(4000).collect::<String>()
    });
    if open {
        response["matchesRequestedHead"] =
            json!(args["sha"] == head && result["head"]["ref"] == args["branch"]);
    } else if args["checks"] == true {
        let checks = send(
            client.get(format!("{endpoint}/commits/{head}/check-runs?per_page=30")),
            token,
        )
        .await?;
        response["checksTotal"] = checks["total_count"].clone();
        response["checks"] = json!(checks["check_runs"]
            .as_array()
            .into_iter()
            .flatten()
            .take(30)
            .map(
                |c| json!({"name":string(c,"name").chars().take(120).collect::<String>(),
                "status":c["status"],"conclusion":c["conclusion"]})
            )
            .collect::<Vec<_>>());
    }
    crate::mcp::secrets::redact_content(&mut response, &[token.to_owned()]);
    Ok(response)
}
