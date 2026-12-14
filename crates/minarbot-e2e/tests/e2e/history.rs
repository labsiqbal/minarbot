//! History paging and search.

use minarbot_testkit::{
    http::{Method, SseReader},
    model::{Reply, ScriptedModel},
    prelude::*,
    providers::AgentSpec,
};
use std::{collections::HashSet, time::Duration};

async fn page(app: &Server, request: &str) -> Result<Vec<Value>> {
    let body = app.get_expect(request, 200).await?;
    let Value::Array(rows) = body else {
        return Err(format!("GET {request}: expected an array, got {body}").into());
    };
    Ok(rows)
}

fn ids(rows: &[Value]) -> Vec<&Value> {
    rows.iter().map(|row| &row["id"]).collect()
}

#[tokio::test]
async fn history_pages_preserve_order_and_conversation_boundaries_across_restart() -> Result<()> {
    let model = ScriptedModel::start().await?;
    model.respond(|_| Reply::text("Done."));
    let root = TestRoot::new()?;
    let mut app = root.start(ServerConfig::new().model(&model)).await?;
    let agent = AgentSpec::new("Reader").runtime("api").create(&app).await?;
    let agent_id = agent["id"].as_str().ok_or("missing agent id")?;
    let channel = app
        .post(
            "/api/channels",
            json!({"id": new_id(), "name": "History", "instructions": "Help.",
                "lead": agent_id, "members": [agent_id]}),
        )
        .await?;
    let channel_id = channel["id"].as_str().ok_or("missing channel id")?;
    let side = app
        .post_expect(
            &format!("/api/agents/{agent_id}/threads"),
            json!({"id": new_id(), "name": "Side"}),
            200,
        )
        .await?;
    let side_id = side["id"].as_str().ok_or("missing side-thread id")?;
    let paths = [
        format!("/api/agents/{agent_id}/turns"),
        format!("/api/channels/{channel_id}/turns"),
        format!("/api/threads/{side_id}/turns"),
    ];
    for path in &paths {
        for n in 0..205 {
            let id = new_id();
            app.post_expect(
                path,
                json!({"id": id, "text": format!("{path} message {n}")}),
                202,
            )
            .await?;
            app.wait_status(&format!("{path}?focus={id}"), &id, "done")
                .await?;
        }
    }
    app.restart().await?;

    for path in &paths {
        let recent = page(&app, path).await?;
        ensure!(
            recent.len() == 100,
            "GET {path}: expected 100 rows, got {}",
            recent.len()
        );
        let first_text = format!("{path} message 105");
        ensure!(
            recent[0]["text"] == first_text,
            "GET {path}: expected first text {first_text:?}, got {}",
            recent[0]["text"]
        );
        let before_recent = format!("{path}?before={}", recent[0]["seq"]);
        let older = page(&app, &before_recent).await?;
        ensure!(
            older.len() == 100,
            "GET {before_recent}: expected 100 rows, got {}",
            older.len()
        );
        let before_older = format!("{path}?before={}", older[0]["seq"]);
        let oldest = page(&app, &before_older).await?;
        ensure!(
            oldest.len() == 5,
            "GET {before_older}: expected 5 rows, got {}",
            oldest.len()
        );
        let all: Vec<_> = oldest.iter().chain(&older).chain(&recent).collect();
        let texts: Vec<_> = all.iter().map(|row| row["text"].clone()).collect();
        let expected: Vec<_> = (0..205)
            .map(|n| json!(format!("{path} message {n}")))
            .collect();
        ensure!(
            texts == expected,
            "GET {path}, {before_recent}, and {before_older}: expected message 0 through 204 in order, got {texts:?}"
        );
        let before_oldest = format!("{path}?before={}", oldest[0]["seq"]);
        let empty = page(&app, &before_oldest).await?;
        ensure!(
            empty.is_empty(),
            "GET {before_oldest}: expected no rows, got {}",
            empty.len()
        );
        let unique: HashSet<_> = all.iter().filter_map(|row| row["id"].as_str()).collect();
        ensure!(
            unique.len() == 205,
            "GET {path}: expected 205 unique string IDs, got {}",
            unique.len()
        );

        let search_path = format!("{path}?q=message%201");
        let search = page(&app, &search_path).await?;
        ensure!(
            search.len() == 100,
            "GET {search_path}: expected 100 rows, got {}",
            search.len()
        );
        let search_before = format!("{search_path}&before={}", search[0]["seq"]);
        let search_older = page(&app, &search_before).await?;
        let search_ids = ids(&search);
        let found: Vec<_> = search_older
            .iter()
            .chain(&search)
            .map(|row| &row["id"])
            .collect();
        let matching: Vec<_> = all
            .iter()
            .filter(|row| {
                row["text"]
                    .as_str()
                    .is_some_and(|text| text.contains("message 1"))
            })
            .map(|row| &row["id"])
            .collect();
        ensure!(
            found == matching,
            "GET {search_path} and {search_before}: expected IDs {matching:?}, got {found:?}"
        );
        let reply_path = format!("{path}?q=Done.");
        let replies = page(&app, &reply_path).await?;
        ensure!(
            replies.len() == 100,
            "GET {reply_path}: expected 100 rows, got {}",
            replies.len()
        );
        let leading_path = format!("{path}?q=%20message%201");
        let leading = page(&app, &leading_path).await?;
        ensure!(
            ids(&leading) == search_ids,
            "GET {leading_path}: expected IDs {search_ids:?}, got {:?}",
            ids(&leading)
        );
        let trailing_path = format!("{path}?q=%20message%201%20");
        let trailing = page(&app, &trailing_path).await?;
        ensure!(
            trailing.is_empty(),
            "GET {trailing_path}: expected no rows, got {}",
            trailing.len()
        );
        let upper_path = format!("{path}?q=MESSAGE");
        let upper = page(&app, &upper_path).await?;
        ensure!(
            upper.len() == 100,
            "GET {upper_path}: expected 100 rows, got {}",
            upper.len()
        );

        let oldest_id = &oldest[0]["id"];
        let focus = oldest_id.as_str().ok_or("missing oldest turn id")?;
        let focus_path = format!("{path}?focus={focus}");
        let selected = page(&app, &focus_path).await?;
        ensure!(
            ids(&selected) == [oldest_id],
            "GET {focus_path}: expected ID {focus}, got {:?}",
            ids(&selected)
        );
        for foreign in paths.iter().filter(|other| *other != path) {
            let request = format!("{foreign}?focus={focus}");
            let reply = app.call(Method::GET, &request, None).await?;
            ensure!(
                reply.status == 404,
                "GET {request}: expected HTTP 404, got {}: {}",
                reply.status,
                reply.body
            );
        }
        for query in ["", "%20", &"a".repeat(201)] {
            let request = format!("{path}?q={query}");
            let reply = app.call(Method::GET, &request, None).await?;
            ensure!(
                reply.status == 400,
                "GET {request}: expected HTTP 400, got {}: {}",
                reply.status,
                reply.body
            );
        }
        let conflict = format!("{path}?q=message&focus={focus}");
        let reply = app.call(Method::GET, &conflict, None).await?;
        ensure!(
            reply.status == 400,
            "GET {conflict}: expected HTTP 400, got {}: {}",
            reply.status,
            reply.body
        );
        let invalid_focus = format!("{path}?focus=invalid");
        let reply = app.call(Method::GET, &invalid_focus, None).await?;
        ensure!(
            reply.status == 404,
            "GET {invalid_focus}: expected HTTP 404, got {}: {}",
            reply.status,
            reply.body
        );

        let literal_id = json!(new_id());
        app.post_expect(
            path,
            json!({"id": literal_id, "text": "100%_ ' OR 1=1 -- 日本語"}),
            202,
        )
        .await?;
        let literal_path =
            format!("{path}?q=100%25_%20%27%20OR%201%3D1%20--%20%E6%97%A5%E6%9C%AC%E8%AA%9E");
        let literal = page(&app, &literal_path).await?;
        ensure!(
            ids(&literal) == [&literal_id],
            "GET {literal_path}: expected ID {literal_id}, got {:?}",
            ids(&literal)
        );
        app.post_expect(path, json!({"id": new_id(), "text": "New arrival"}), 202)
            .await?;
        let stable = page(&app, &before_recent).await?;
        ensure!(
            ids(&stable) == ids(&older),
            "GET {before_recent} after new arrival: expected IDs {:?}, got {:?}",
            ids(&older),
            ids(&stable)
        );
        for cursor in ["0", "-1", "1.5", "NaN", "9007199254740992", ""] {
            let request = format!("{path}?before={cursor}");
            let reply = app.call(Method::GET, &request, None).await?;
            ensure!(
                reply.status == 400,
                "GET {request}: expected HTTP 400, got {}: {}",
                reply.status,
                reply.body
            );
        }
    }

    let request = format!("{}?before=2&focus={}", paths[1], new_id());
    let reply = app.call(Method::GET, &request, None).await?;
    ensure!(
        reply.status == 400,
        "GET {request}: expected HTTP 400, got {}: {}",
        reply.status,
        reply.body
    );
    Ok(())
}

/// Find answers with the IDs of matching turns, newest first, and the
/// history page that shows each one; it never mixes conversations.
#[tokio::test]
async fn find_returns_matches_with_their_pages_and_stays_in_its_conversation() -> Result<()> {
    let model = ScriptedModel::start().await?;
    model.respond(|_| Reply::text("Done."));
    let root = TestRoot::new()?;
    let mut app = root.start(ServerConfig::new().model(&model)).await?;
    let agent = AgentSpec::new("Finder").runtime("api").create(&app).await?;
    let agent_id = agent["id"].as_str().ok_or("missing agent id")?.to_owned();
    let channel = app
        .post(
            "/api/channels",
            json!({"id": new_id(), "name": "Finding", "instructions": "Help.",
                "lead": agent_id, "members": [agent_id]}),
        )
        .await?;
    let channel_id = channel["id"]
        .as_str()
        .ok_or("missing channel id")?
        .to_owned();
    let side = app
        .post_expect(
            &format!("/api/agents/{agent_id}/threads"),
            json!({"id": new_id(), "name": "Side"}),
            200,
        )
        .await?;
    let side_id = side["id"]
        .as_str()
        .ok_or("missing side-thread id")?
        .to_owned();
    // 250 turns in each conversation, interleaved; every 20th mentions the
    // needle, in its text or in its reply.
    let owners = [
        (None, None, format!("/api/agents/{agent_id}/turns")),
        (
            None,
            Some(channel_id.clone()),
            format!("/api/channels/{channel_id}/turns"),
        ),
        (
            Some(side_id.clone()),
            None,
            format!("/api/threads/{side_id}/turns"),
        ),
    ];
    app.edit_database(|db| {
        for n in 0..250 {
            for (index, (thread, channel, _)) in owners.iter().enumerate() {
                let (text, reply) = match n % 20 {
                    0 => (format!("Where is the NEEDLE {n}?"), "Done.".to_owned()),
                    10 => (format!("Question {n}"), format!("The needle {n} is here.")),
                    _ => (format!("Question {n}"), "Done.".to_owned()),
                };
                db.execute(
                    "INSERT INTO turns(id,agent,channel,thread,text,reply,status,created) VALUES (?,?,?,?,?,?,'done','2026-11-14T00:00:00.000Z')",
                    (format!("00000000-0000-4000-8{index:03}-{n:012}"), &agent_id, channel, thread, text, reply),
                )?;
            }
        }
        Ok(())
    })
    .await?;
    for (index, (_, _, path)) in owners.iter().enumerate() {
        let all = {
            let mut rows = page(&app, path).await?;
            while rows.len() % 100 == 0 && !rows.is_empty() {
                let older = page(&app, &format!("{path}?before={}", rows[0]["seq"])).await?;
                if older.is_empty() {
                    break;
                }
                rows.splice(0..0, older);
            }
            rows
        };
        ensure!(all.len() == 250, "{path}: {} turns", all.len());
        let found = app
            .get_expect(&format!("{path}/find?q=needle"), 200)
            .await?;
        ensure!(
            found["count"] == 25 && found["more"] == false,
            "{path}: {found}"
        );
        let matches = found["matches"].as_array().ok_or("matches")?;
        let expected = (0..250)
            .rev()
            .filter(|n| n % 10 == 0)
            .map(|n| json!(format!("00000000-0000-4000-8{index:03}-{n:012}")))
            .collect::<Vec<_>>();
        ensure!(
            matches
                .iter()
                .map(|hit| hit["id"].clone())
                .collect::<Vec<_>>()
                == expected,
            "{path}: matches {found}"
        );
        // A match in the latest page needs no page; an older one names the
        // page that shows it with the ten turns after it.
        for hit in matches {
            let id = hit["id"].as_str().ok_or("match id")?;
            let position = all
                .iter()
                .position(|row| row["id"] == id)
                .ok_or("match turn")?;
            if position >= 150 {
                ensure!(hit["page"].is_null(), "{path}: {hit} is on the latest page");
                continue;
            }
            let shown = page(&app, &format!("{path}?before={}", hit["page"])).await?;
            let at = shown.iter().position(|row| row["id"] == id);
            ensure!(
                at.is_some_and(|at| shown.len() - at == 10),
                "{path}: page {} for {hit} shows it at {at:?} of {}",
                hit["page"],
                shown.len()
            );
        }
        // Matches page with `before`; the count stays the whole conversation's.
        let older = app
            .get_expect(
                &format!("{path}/find?q=needle&before={}", matches[19]["seq"]),
                200,
            )
            .await?;
        ensure!(
            older["count"] == 25
                && older["matches"].as_array().map(Vec::as_slice) == Some(&matches[20..]),
            "{path}: older matches {older}"
        );
        let none = app
            .get_expect(&format!("{path}/find?q=haystack"), 200)
            .await?;
        ensure!(
            none == json!({"count": 0, "matches": [], "more": false}),
            "{path}: {none}"
        );
        for query in [
            "q=",
            "q=%20",
            &format!("q={}", "a".repeat(201)),
            "q=a&before=0",
            "q=a&before=x",
            "q=a&focus=1",
            "q=a&q=b",
        ] {
            let request = format!("{path}/find?{query}");
            let reply = app.call(Method::GET, &request, None).await?;
            ensure!(
                reply.status == 400,
                "GET {request}: HTTP {}: {}",
                reply.status,
                reply.body
            );
        }
    }
    let reply = app
        .call(
            Method::GET,
            &format!("/api/threads/{}/turns/find?q=a", new_id()),
            None,
        )
        .await?;
    ensure!(reply.status == 404, "unknown thread: HTTP {}", reply.status);
    Ok(())
}

/// The next `changed` notice on `stream`, skipping streaming text.
async fn notice(stream: &mut SseReader) -> Result<String> {
    loop {
        let (name, data) = stream.next_event_within(Duration::from_secs(20)).await?;
        if name == "changed" {
            return Ok(data);
        }
    }
}

/// What a read from `cursor` answers, applied to `page` as the client does.
async fn read_after(
    app: &Server,
    path: &str,
    cursor: &str,
    page: &mut Vec<Value>,
) -> Result<String> {
    let answer = app
        .get_expect(&format!("{path}?after={cursor}"), 200)
        .await?;
    let turns = answer["turns"].as_array().ok_or("no turns")?;
    if answer["full"] == true {
        *page = turns.clone();
    } else {
        let removed = answer["removed"].as_array().ok_or("no removed")?;
        page.retain(|row| {
            !removed.contains(&row["id"]) && !turns.iter().any(|turn| turn["id"] == row["id"])
        });
        page.extend(turns.iter().cloned());
        page.sort_by_key(|row| row["seq"].as_u64());
    }
    Ok(answer["cursor"].as_str().ok_or("no cursor")?.to_owned())
}

#[tokio::test]
async fn an_open_conversation_reads_only_what_changed_and_after_a_gap_the_whole_truth() -> Result<()>
{
    let model = ScriptedModel::start().await?;
    model.respond(|request| Reply::text(format!("Echo: {}", request.last_user_text().trim())));
    let root = TestRoot::new()?;
    let mut app = root.start(ServerConfig::new().model(&model)).await?;
    let agent = AgentSpec::new("Reader").runtime("api").create(&app).await?;
    let path = format!(
        "/api/agents/{}/turns",
        agent["id"].as_str().ok_or("agent id")?
    );
    let send = async |app: &Server, text: &str| -> Result<String> {
        let id = new_id();
        app.post_expect(&path, json!({"id": id, "text": text}), 202)
            .await?;
        app.wait_status(&path, &id, "done").await?;
        Ok(id)
    };
    send(&app, "First").await?;
    let mut shown = Vec::new();
    let mut cursor = read_after(&app, &path, "", &mut shown).await?;
    ensure!(shown.len() == 1, "first page {shown:?}");

    // The stream names the conversation's cursor, then announces a change.
    let mut stream = SseReader::connect(&app, &format!("{path}/stream")).await?;
    let (name, hello) = stream.next_event_within(Duration::from_secs(20)).await?;
    ensure!(name == "hello", "first event {name}: {hello}");
    let second = send(&app, "Second").await?;
    notice(&mut stream).await?;
    let answer = app
        .get_expect(&format!("{path}?after={cursor}"), 200)
        .await?;
    ensure!(
        answer["full"] == false
            && answer["turns"]
                .as_array()
                .is_some_and(|turns| turns.iter().all(|turn| turn["id"] == second.as_str())),
        "only the new turn: {answer}"
    );
    cursor = read_after(&app, &path, &cursor, &mut shown).await?;

    // Changes while nobody listens, then a restart: the cursor reads them all.
    drop(stream);
    send(&app, "Third").await?;
    app.restart().await?;
    send(&app, "Fourth").await?;
    let mut stream = SseReader::connect(&app, &format!("{path}/stream")).await?;
    let (name, _) = stream.next_event_within(Duration::from_secs(20)).await?;
    ensure!(name == "hello", "first event after restart {name}");
    read_after(&app, &path, &cursor, &mut shown).await?;
    let whole = page(&app, &path).await?;
    ensure!(
        shown == whole,
        "page after the gap {shown:?}\nwhole {whole:?}"
    );
    Ok(())
}
