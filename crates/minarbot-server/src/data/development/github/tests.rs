use super::*;
use crate::db::Result as TestResult;
use axum::{
    body::Bytes,
    http::{HeaderMap, Method, Uri},
    Json, Router,
};
use tokio::sync::mpsc;

const TOKEN: &str = "github_pat_ThisIsAFixtureNotARealCredential";
const SHA: &str = "42c790f247b9fd7519f09ca78f6d169aa627cab1";

#[tokio::test]
async fn draft_and_review_use_only_the_given_head_and_project() -> TestResult<()> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let api = format!("http://{}", listener.local_addr()?);
    let (sender, mut calls) = mpsc::unbounded_channel();
    let peer = Router::new().fallback(move |method:Method, uri:Uri, headers:HeaderMap, body:Bytes| {
        let sender=sender.clone();
        async move {
            if headers["authorization"]!=format!("Bearer {TOKEN}") {
                return Json(Value::Null);
            }
            let args=serde_json::from_slice::<Value>(&body).unwrap_or_default();
            let path=uri.path();
            let _=sender.send((format!("{method} {uri}"),args));
            let data = if path == "/repos/team/app/git/ref/heads/fix/copy" {
                json!({"object":{"sha":SHA},"ref":"refs/heads/fix/copy"})
            } else if path==format!("/repos/team/app/commits/{SHA}/check-runs") {
                json!({"total_count":1,"check_runs":[{"name":"Rust","status":"completed","conclusion":"success","extra":"discard"}]})
            } else if matches!(path,"/repos/team/app/pulls"|"/repos/team/app/pulls/32") {
                json!({"number":32,"state":"open","title":"Fix copy","body":format!("Review {TOKEN}"),
                    "draft":true,"base":{"repo":{"full_name":"team/app"},"ref":"trunk"},
                    "head":{"sha":SHA,"repo":{"full_name":"team/app"},"ref":"fix/copy"}})
            } else {
                Value::Null
            };
            Json(data)
        }
    });
    let handle = crate::supervisor::spawn("GitHub fixture", async move {
        axum::serve(listener, peer).await
    });
    let client = Client::builder().no_proxy().build()?;
    let mut grant = Access {
        project: "A".into(),
        repo: "team/app".into(),
        base: "trunk".into(),
        read: true,
        write: false,
        prefixes: "fix/,agent/".into(),
    };
    let draft =
        json!({"title":"Fix copy","body":"Checked on a phone.","branch":"fix/copy","sha":SHA});
    let open = "github_open_pr";
    assert_eq!(
        call(&client, &api, &grant, TOKEN, open, &draft)
            .await
            .map_err(|e| e.status),
        Err(403)
    );
    grant.write = true;
    for (field, value) in [
        ("branch", "trunk"),
        ("base", "other"),
        ("repo", "elsewhere/app"),
        ("sha", "HEAD"),
    ] {
        let mut invalid = draft.clone();
        invalid[field] = json!(value);
        assert!(call(&client, &api, &grant, TOKEN, open, &invalid)
            .await
            .is_err());
    }
    assert!(calls.try_recv().is_err());
    let mut stale = draft.clone();
    stale["sha"] = json!("f".repeat(40));
    assert_eq!(
        call(&client, &api, &grant, TOKEN, open, &stale)
            .await
            .map_err(|e| e.status),
        Err(409)
    );
    let get_ref = "GET /repos/team/app/git/ref/heads/fix/copy";
    assert_eq!(calls.try_recv()?.0, get_ref);
    assert!(calls.try_recv().is_err());
    let created = call(&client, &api, &grant, TOKEN, open, &draft)
        .await
        .map_err(|e| e.message)?;
    assert_eq!(calls.try_recv()?.0, get_ref);
    assert_eq!(
        calls.try_recv()?,
        (
            "POST /repos/team/app/pulls".into(),
            json!({
                "head":"fix/copy","base":"trunk","draft":true,"title":"Fix copy","body":"Checked on a phone."
            })
        )
    );
    assert_eq!(created["matchesRequestedHead"], true);
    assert_eq!(created["url"], "https://github.com/team/app/pull/32");
    assert!(!created.to_string().contains(TOKEN));
    grant.write = false;
    let review = call(
        &client,
        &api,
        &grant,
        TOKEN,
        "github_read_pr",
        &json!({"number":32,"checks":true}),
    )
    .await
    .map_err(|e| e.message)?;
    assert_eq!(calls.try_recv()?.0, "GET /repos/team/app/pulls/32");
    assert_eq!(
        calls.try_recv()?.0,
        format!("GET /repos/team/app/commits/{SHA}/check-runs?per_page=30")
    );
    assert_eq!(review["headSha"], SHA);
    assert_eq!(
        review["checks"],
        json!([{"name":"Rust","status":"completed","conclusion":"success"}])
    );
    assert!(!review.to_string().contains(TOKEN));
    assert!(calls.try_recv().is_err());
    handle.abort();
    Ok(())
}
