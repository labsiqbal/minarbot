use super::*;

type Test<T = ()> = crate::db::Result<T>;

const THREAD: &str = "00000000-0000-4000-8000-0000000000aa";
const HANDOFF: &str = "00000000-0000-4000-8000-0000000000";

struct Fixture {
    database: crate::db::Database,
    directory: std::path::PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}

fn message(failure: Failure) -> String {
    failure.message
}

impl Fixture {
    /// A Chief of Staff with a main chat (`ask`) and a second conversation
    /// (`other`), and a project with two sections.
    fn new() -> Test<Self> {
        let directory =
            std::env::temp_dir().join(format!("minarbot-vulp-tasks-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&directory)?;
        let database = crate::db::open(&directory.join("app.sqlite"), false, 0)?;
        let fixture = Self {
            database,
            directory,
        };
        let db = &fixture.database.connection;
        crate::files::init(db)?;
        crate::data::initialize(&fixture.database)?;
        crate::turns::initialize(db).map_err(message)?;
        crate::connectors::initialize(db).map_err(message)?;
        crate::mcp::vulp_handoff::initialize(db).map_err(message)?;
        crate::computer::initialize(db)?;
        crate::data::attention::initialize(db)?;
        db.execute(
            "INSERT OR IGNORE INTO agents(id,name,model,instructions) VALUES (?,'Vulp','m','')",
            [guide::ID],
        )?;
        db.execute_batch(
            "INSERT INTO agents(id,name,model,instructions) VALUES ('raka','Raka','m',''),('tara','Tara','m','');
             INSERT INTO local_projects(id,name,description,created,updated,channel) VALUES ('p','Orbit','',0,0,'build');
             INSERT INTO channels(id,name,instructions,lead,project) VALUES ('build','build','','raka','p'),('copy','copy','','raka','p');
             INSERT INTO local_project_sections(project,channel,name,position) VALUES ('p','build','Build',0),('p','copy','Copy',1);
             INSERT INTO threads(id,agent,name) VALUES ('notes','raka','Release notes');",
        )?;
        db.execute(
            "INSERT INTO threads(id,agent,name) VALUES (?,?,'Second chat')",
            [THREAD, guide::ID],
        )?;
        db.execute("INSERT INTO turns(id,agent,text,status,created) VALUES ('ask',?,'Go','done','2026-01-01')", [guide::ID])?;
        db.execute("INSERT INTO turns(id,agent,thread,text,status,created) VALUES ('other',?,?,'Go','done','2026-01-01')", [guide::ID, THREAD])?;
        Ok(fixture)
    }

    fn db(&self) -> &Connection {
        &self.database.connection
    }

    /// Hands `turn` to a section or thread from the turn `from`.
    fn hand(&self, number: u8, from: &str, place: (&str, &str), turn: &str) -> Test<String> {
        let id = format!("{HANDOFF}{number:02}");
        let (section, thread) = match place {
            ("section", section) => (Some(section), None),
            (_, thread) => (None, Some(thread)),
        };
        let agent = if number.is_multiple_of(2) {
            "tara"
        } else {
            "raka"
        };
        self.db().execute(
            "INSERT INTO turns(id,agent,channel,thread,parent,text,status,created) VALUES (?,?,?,?,?,'Work','queued','2026-01-01')",
            rusqlite::params![turn, agent, section, thread, from],
        )?;
        self.db().execute(
            "INSERT INTO vulp_handoffs(id,turn,request,kind,project,project_name,section,section_name,thread,agent,agent_name,target_turn,summary,url,created)
             VALUES (?1,?2,?1,?3,?4,'Old name',?5,CASE WHEN ?5 IS NULL THEN '' ELSE 'Old section' END,?6,?7,?7,?8,'Do the work','/rooms/x',?9)",
            rusqlite::params![
                id,
                from,
                if section.is_some() { "project_section" } else { "agent_thread" },
                section.map(|_| "p"),
                section,
                thread,
                agent,
                turn,
                i64::from(number) * 1000
            ],
        )?;
        Ok(id)
    }

    fn end(&self, turn: &str, status: &str, at: i64) -> Test {
        self.db().execute(
            "UPDATE turns SET status=?2,reply=CASE ?2 WHEN 'done' THEN '**All** good' END,error=CASE ?2 WHEN 'failed' THEN 'Provider limit' END,stopped_at='2026-01-02T00:00:00Z' WHERE id=?1",
            [turn, status],
        )?;
        self.db().execute(
            "UPDATE turns SET attention_finished_at=? WHERE id=?",
            rusqlite::params![at, turn],
        )?;
        Ok(())
    }

    fn read(&self, query: &[(&str, &str)]) -> Test<Value> {
        let query = query
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect::<Vec<_>>();
        Ok(list(self.db(), &query).map_err(message)?)
    }

    /// Each card as `[title, group, status]`, in the listed order.
    fn shown(&self) -> Test<Vec<Value>> {
        let listing = self.read(&[])?;
        let cards = listing["cards"].as_array().ok_or("cards")?;
        Ok(cards
            .iter()
            .map(|card| json!([card["title"], card["group"], card["status"]]))
            .collect())
    }
}

#[test]
fn a_card_is_done_only_when_its_last_step_succeeded() {
    for (statuses, asks, expected) in [
        (&["running"][..], true, "needs_you"),
        (&["waiting"], false, "needs_you"),
        (&["done", "running"], false, "working"),
        (&["running", "queued"], false, "working"),
        (&["done", "queued"], false, "queued"),
        (&["paused"], false, "queued"),
        (&["failed", "done"], false, "done"),
        (&["done", "failed"], false, "stopped"),
        (&["cancelled"], false, "stopped"),
        (&["interrupted"], false, "stopped"),
        (&["removed"], false, "stopped"),
    ] {
        assert_eq!(group(statuses, asks), expected, "{statuses:?} {asks}");
    }
}

#[test]
fn a_step_waiting_on_others_or_on_a_paired_machine_is_still_at_work() {
    let local = |turn, paused, delegated, discussing| {
        step_status(Some(turn), paused, delegated, None, discussing)
    };
    assert_eq!(local("queued", false, false, false), "queued");
    assert_eq!(local("queued", true, false, false), "paused");
    assert_eq!(local("queued", true, true, false), "running");
    assert_eq!(local("done", false, false, true), "running");
    assert_eq!(local("done", false, false, false), "done");
    let remote = |state| step_status(Some("queued"), true, false, Some(state), false);
    assert_eq!(remote("running"), "running");
    assert_eq!(remote("waiting"), "waiting");
    assert_eq!(remote("queued"), "queued");
    assert_eq!(step_status(None, false, false, None, false), "removed");
}

#[test]
fn a_review_in_the_same_section_is_the_next_step_of_its_card() -> Test {
    let fixture = Fixture::new()?;
    fixture.hand(1, "ask", ("section", "build"), "t1")?;
    fixture.end("t1", "done", 10)?;
    assert_eq!(fixture.shown()?, [json!(["Build", "done", "done"])]);
    fixture.hand(2, "ask", ("section", "build"), "t2")?;
    assert_eq!(fixture.shown()?, [json!(["Build", "queued", "queued"])]);
    let card = fixture.read(&[])?["cards"][0].clone();
    assert_eq!(card["project"], "Orbit");
    let steps = card["steps"].as_array().ok_or("steps")?;
    let steps = steps.iter().map(|s| json!([s["agent"], s["status"]]));
    assert_eq!(
        steps.collect::<Vec<_>>(),
        [json!(["raka", "done"]), json!(["tara", "queued"])]
    );
    // The review fails: the card no longer counts as done.
    fixture.end("t2", "failed", 20)?;
    let card = fixture.read(&[])?["cards"][0].clone();
    assert_eq!(card["group"], "stopped");
    assert_eq!(card["status"], "failed");
    assert_eq!(card["excerpt"], "Provider limit");
    Ok(())
}

#[test]
fn requests_come_first_and_name_where_they_are_answered() -> Test {
    let fixture = Fixture::new()?;
    fixture.hand(1, "ask", ("section", "build"), "t1")?;
    fixture.hand(3, "ask", ("section", "copy"), "t3")?;
    fixture.hand(5, "ask", ("thread", "notes"), "t5")?;
    fixture.end("t3", "cancelled", 10)?;
    // The builder passed the work on, and that agent asks twice.
    fixture.db().execute_batch(
        "INSERT INTO threads(id,agent,name) VALUES ('side','tara','Side');
         INSERT INTO turns(id,agent,thread,parent,text,status,created,paused) VALUES ('child','tara','side','t1','Help','queued','2026-01-01',1);
         UPDATE turns SET paused=1,waiting_for='child' WHERE id='t1';
         INSERT INTO questions(id,turn,call_id,call,prompt,choices,after_output,after_action) VALUES
             ('q1','child','c1','{}','Which?','[]',0,0),('q2','child','c2','{}','When?','[]',0,0);",
    )?;
    assert_eq!(
        fixture.shown()?,
        [
            json!(["Release notes", "queued", "queued"]),
            json!(["Build", "needs_you", "waiting"]),
            json!(["Copy", "stopped", "cancelled"]),
        ]
    );
    let listing = fixture.read(&[])?;
    assert_eq!(listing["needsYou"], 1);
    assert_eq!(
        listing["cards"][1]["requests"],
        json!([{
            "turn": "child", "focus": "child", "asks": ["question:q1", "question:q2"],
            "base": "/api/threads/side", "scope": "thread:side",
            "url": "/agents/tara/conversations/side?focus=child",
        }])
    );
    fixture
        .db()
        .execute("UPDATE questions SET answer='Blue'", [])?;
    let listing = fixture.read(&[])?;
    assert_eq!(listing["needsYou"], 0);
    assert_eq!(listing["cards"][1]["group"], "working");
    Ok(())
}

#[test]
fn a_result_is_new_until_opened_and_a_retry_is_new_again() -> Test {
    let fixture = Fixture::new()?;
    let id = fixture.hand(1, "ask", ("section", "build"), "t1")?;
    let step = || -> Test<Value> { Ok(fixture.read(&[])?["cards"][0]["steps"][0].clone()) };
    assert_eq!(step()?["fresh"], false);
    fixture.end("t1", "failed", 10)?;
    let failed = step()?;
    assert_eq!(failed["fresh"], true);
    let open = |result: &Value| {
        let body = json!({"results": [{"handoff": id, "result": result}]});
        seen(fixture.db(), &body).map_err(message)
    };
    open(&failed["result"])?;
    assert_eq!(step()?["fresh"], false);
    fixture.end("t1", "done", 20)?;
    let done = step()?;
    assert_eq!(done["fresh"], true);
    // Opening the old result late leaves the new one new.
    open(&failed["result"])?;
    assert_eq!(step()?["fresh"], true);
    open(&done["result"])?;
    assert_eq!(step()?["fresh"], false);
    for body in [
        json!({}),
        json!({"results": []}),
        json!({"results": [{"handoff": "x", "result": "done:1"}]}),
    ] {
        assert!(seen(fixture.db(), &body).is_err(), "{body}");
    }
    Ok(())
}

#[test]
fn a_conversation_lists_its_own_work_and_older_results_on_request() -> Test {
    let fixture = Fixture::new()?;
    fixture.hand(1, "ask", ("section", "build"), "t1")?;
    fixture.hand(3, "ask", ("section", "copy"), "t3")?;
    fixture.hand(5, "other", ("thread", "notes"), "t5")?;
    fixture.end("t1", "done", 10)?;
    fixture.end("t3", "done", 20)?;
    let titles = |query: &[(&str, &str)]| -> Test<Value> {
        let listing = fixture.read(query)?;
        let cards = listing["cards"].as_array().ok_or("cards")?;
        let titles = cards.iter().map(|card| card["title"].clone());
        Ok(json!([titles.collect::<Vec<_>>(), listing["older"]]))
    };
    assert_eq!(titles(&[("limit", "1")])?, json!([["Copy"], true]));
    assert_eq!(titles(&[])?, json!([["Copy", "Build"], false]));
    assert_eq!(
        titles(&[("thread", THREAD)])?,
        json!([["Release notes"], false])
    );
    for query in [("limit", "0"), ("thread", "x"), ("other", "1")] {
        assert!(fixture.read(&[query]).is_err(), "{query:?}");
    }
    Ok(())
}

#[test]
fn a_report_is_the_whole_reply_or_the_error() -> Test {
    let fixture = Fixture::new()?;
    let id = fixture.hand(1, "ask", ("section", "build"), "t1")?;
    fixture.end("t1", "done", 10)?;
    let read = report(fixture.db(), &id).map_err(message)?;
    assert_eq!(read["reply"], "**All** good");
    assert_eq!(read["base"], "/api/channels/build");
    fixture.end("t1", "failed", 20)?;
    let read = report(fixture.db(), &id).map_err(message)?;
    assert_eq!(read["error"], "Provider limit");
    assert!(report(fixture.db(), "missing").is_err());
    Ok(())
}

#[test]
fn results_from_before_the_mark_existed_are_not_new() -> Test {
    let fixture = Fixture::new()?;
    fixture.hand(1, "ask", ("section", "build"), "t1")?;
    fixture.end("t1", "done", 10)?;
    fixture
        .db()
        .execute_batch("ALTER TABLE vulp_handoffs DROP COLUMN seen")?;
    crate::mcp::vulp_handoff::initialize(fixture.db()).map_err(message)?;
    assert_eq!(fixture.read(&[])?["cards"][0]["steps"][0]["fresh"], false);
    Ok(())
}

#[test]
fn the_step_that_asks_is_the_one_that_waits() -> Test {
    let fixture = Fixture::new()?;
    fixture.hand(1, "ask", ("section", "build"), "t1")?;
    fixture.hand(2, "ask", ("section", "build"), "t2")?;
    fixture.db().execute_batch(
        "UPDATE turns SET paused=1 WHERE id='t1';
         INSERT INTO questions(id,turn,call_id,call,prompt,choices,after_output,after_action) VALUES
             ('q1','t1','c1','{}','Which?','[]',0,0);",
    )?;
    let card = fixture.read(&[])?["cards"][0].clone();
    assert_eq!(card["group"], "needs_you");
    let steps = card["steps"].as_array().ok_or("steps")?;
    let steps = steps.iter().map(|step| step["status"].clone());
    assert_eq!(steps.collect::<Vec<_>>(), ["waiting", "queued"]);
    Ok(())
}
