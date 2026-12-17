// Which turns of a conversation changed, so an open conversation reads only
// those. Every row a conversation page shows belongs to a turn: a trigger on
// each table the page reads notes that turn with the next revision. A turn
// that left a conversation, or was deleted, stays noted as removed.
//
// This file is the server's (`data::changes`) and the schema test's
// (`sa_schema`), so it stands alone.

/// The tables. Their definitions never change, so creating them only when
/// missing is enough.
pub const TURN_CHANGE_TABLES: &str = "CREATE TABLE IF NOT EXISTS turn_changes(conversation TEXT NOT NULL,turn TEXT NOT NULL,revision INTEGER NOT NULL,removed INTEGER NOT NULL DEFAULT 0,PRIMARY KEY(conversation,turn)) STRICT,WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS turn_changes_conversation ON turn_changes(conversation,revision);
CREATE INDEX IF NOT EXISTS turn_changes_revision ON turn_changes(revision);
CREATE TABLE IF NOT EXISTS turn_change_epoch(id INTEGER PRIMARY KEY CHECK(id=1),epoch TEXT NOT NULL) STRICT;
INSERT OR IGNORE INTO turn_change_epoch VALUES(1,lower(hex(randomblob(8))));";

/// One table a conversation page reads, and the turns a row of it shows on.
struct Source {
    table: &'static str,
    /// The turn ids a row `R` shows on: what follows `SELECT`. (Written
    /// without it, these fragments are not statements of their own.)
    turns: &'static str,
    /// When set, an update counts only when this holds over `NEW` and `OLD`.
    shows: Option<&'static str>,
}

const fn of(table: &'static str, turns: &'static str) -> Source {
    Source {
        table,
        turns,
        shows: None,
    }
}

/// The tables whose rows a turn on the page shows, apart from `turns`.
const SOURCES: &[Source] = &[
    of("queue_edits", "R.turn"),
    of("flow_tool_calls", "R.turn"),
    of("generated_files", "R.turn"),
    of("mcp_files", "R.turn"),
    of("image_generations", "R.turn"),
    of("component_replies", "R.turn"),
    of("html_replies", "R.turn"),
    of("mcp_apps", "R.turn"),
    of("turn_waits", "R.turn"),
    of("questions", "R.turn"),
    of("composio_calls", "R.turn"),
    of("harness_approvals", "R.turn"),
    of("computer_waits", "R.turn"),
    of("guide_changes", "R.turn"),
    of("guide_screens", "R.turn"),
    of("vulp_handoffs", "R.turn"),
    of("vulp_routes", "R.turn"),
    of("provider_calls", "R.turn"),
    Source {
        table: "provider_stream_segments",
        turns: "turn FROM provider_calls WHERE seq=R.call",
        // The text of a streaming reply reaches open pages over the
        // conversation stream; it is saved about once a second.
        shows: Some("NEW.kind IS NOT OLD.kind OR NEW.id IS NOT OLD.id OR NEW.state IS NOT OLD.state OR NEW.final IS NOT OLD.final OR NEW.call IS NOT OLD.call OR NEW.ordinal IS NOT OLD.ordinal"),
    },
    of("memory_recall_metrics", "R.turn"),
    of("turn_step_diagnostics", "R.turn"),
    of("harness_steps", "R.turn"),
    of("verification_artifacts", "R.turn"),
    of("turn_notices", "R.turn"),
    of("workspace_checkpoints", "R.turn"),
    of("coordination", "R.turn"),
    of("goal_turns", "R.turn"),
    of("agent_fallback_turns", "R.turn"),
    of("local_routine_reports", "R.message"),
    of("dispatch_links", "R.source_turn UNION SELECT R.target_turn"),
    of("agent_requests", "R.turn"),
    // A deleted delivery no longer leads from its turn to the asking one.
    of(
        "agent_deliveries",
        "R.turn UNION SELECT turn FROM agent_requests WHERE id=R.request",
    ),
    of("agent_reply_claims", "R.consumer"),
    of("delegation_tasks", "R.creator_turn UNION SELECT R.delivery"),
    of("delegation_waits", "R.turn"),
    of("remote_agent_calls", "R.delivery"),
    // A delegated turn shows the swarm it runs, found by the turn or by the
    // thread it works in.
    of(
        "swarm_runs",
        "R.parent_turn UNION SELECT d.turn FROM agent_deliveries d JOIN turns t ON t.id=d.turn WHERE t.thread=R.thread",
    ),
    of(
        "swarm_workers",
        "parent_turn FROM swarm_runs WHERE id=R.swarm_id UNION SELECT d.turn FROM agent_deliveries d JOIN turns t ON t.id=d.turn WHERE t.thread=(SELECT thread FROM swarm_runs WHERE id=R.swarm_id)",
    ),
    of(
        "swarm_events",
        "parent_turn FROM swarm_runs WHERE id=R.swarm_id UNION SELECT d.turn FROM agent_deliveries d JOIN turns t ON t.id=d.turn WHERE t.thread=(SELECT thread FROM swarm_runs WHERE id=R.swarm_id)",
    ),
    // Every turn of a room discussion shows the discussion.
    of(
        "room_turns",
        "R.turn UNION SELECT R.root UNION SELECT turn FROM room_turns WHERE root=R.root",
    ),
    of(
        "room_discussions",
        "R.root UNION SELECT turn FROM room_turns WHERE root=R.root",
    ),
    of(
        "room_messages",
        "R.root UNION SELECT turn FROM room_turns WHERE root=R.root",
    ),
    of(
        "room_dispatches",
        "R.root UNION SELECT turn FROM room_turns WHERE root=R.root",
    ),
];

/// Tables whose rows show on the turns of many conversations: a change to
/// one makes every open conversation read its page again. They change
/// rarely: a rename, a deleted file, another workspace.
struct Reset {
    table: &'static str,
    /// When set, only an update that changes these columns counts.
    columns: Option<&'static str>,
}

const RESETS: &[Reset] = &[
    Reset {
        table: "agents",
        columns: Some("name,role"),
    },
    Reset {
        table: "files",
        columns: Some("name,deleted,scope"),
    },
    Reset {
        table: "threads",
        columns: Some("agent,deleted,archived"),
    },
    Reset {
        table: "channels",
        columns: Some("project,lead"),
    },
    Reset {
        table: "channel_members",
        columns: None,
    },
    Reset {
        table: "local_project_threads",
        columns: None,
    },
    Reset {
        table: "local_projects",
        columns: None,
    },
];

/// The tables whose triggers note changes, for the tests that hold every
/// table a page reads to one of them.
#[cfg(test)]
pub fn turn_change_tables() -> Vec<&'static str> {
    std::iter::once("turns")
        .chain(SOURCES.iter().map(|source| source.table))
        .chain(RESETS.iter().map(|reset| reset.table))
        .collect()
}

/// The table or view a trigger is on; none for a view.
pub fn trigger_table(sql: &str) -> Option<&str> {
    let mut words = sql.split_whitespace();
    if !words.next()?.eq_ignore_ascii_case("create")
        || !words.next()?.eq_ignore_ascii_case("trigger")
    {
        return None;
    }
    words
        .skip_while(|word| !word.eq_ignore_ascii_case("on"))
        .nth(1)
}

/// The conversation a turn row `T` belongs to, as `turn_changes` names it.
fn conversation(row: &str) -> String {
    format!("CASE WHEN {row}.channel IS NOT NULL THEN 'channels:'||{row}.channel WHEN {row}.thread IS NOT NULL THEN 'threads:'||{row}.thread ELSE 'agents:'||{row}.agent END")
}

const NEXT: &str = "(SELECT coalesce(max(revision),0)+1 FROM turn_changes)";

/// The views and triggers by name, as `sqlite_schema` stores them.
pub fn turn_change_objects() -> Vec<(String, String)> {
    let mut objects = vec![
        // Inserting a turn id notes it changed, and with it the turns whose
        // page row shows it: the one that asked for it as a delegated task or
        // claimed its reply, and the other turns of its room discussion.
        (
            "turn_touch".to_owned(),
            "CREATE VIEW turn_touch(turn) AS SELECT NULL WHERE 0".to_owned(),
        ),
        (
            "turn_touch_insert".to_owned(),
            format!(
                "CREATE TRIGGER turn_touch_insert INSTEAD OF INSERT ON turn_touch BEGIN INSERT INTO turn_changes(conversation,turn,revision) SELECT {},t.id,{NEXT} FROM turns t WHERE t.id IN(SELECT NEW.turn UNION SELECT r.turn FROM agent_deliveries d JOIN agent_requests r ON r.id=d.request WHERE d.turn=NEW.turn UNION SELECT consumer FROM agent_reply_claims WHERE delivery=NEW.turn UNION SELECT member.turn FROM room_turns own JOIN room_turns member ON member.root=own.root WHERE own.turn=NEW.turn UNION SELECT root FROM room_turns WHERE turn=NEW.turn) ON CONFLICT(conversation,turn) DO UPDATE SET revision=excluded.revision,removed=0; END",
                conversation("t")
            ),
        ),
        // A change every open conversation reads in full.
        (
            "turn_reset".to_owned(),
            "CREATE VIEW turn_reset(reason) AS SELECT NULL WHERE 0".to_owned(),
        ),
        (
            "turn_reset_insert".to_owned(),
            format!("CREATE TRIGGER turn_reset_insert INSTEAD OF INSERT ON turn_reset BEGIN INSERT INTO turn_changes(conversation,turn,revision) VALUES('*','',{NEXT}) ON CONFLICT(conversation,turn) DO UPDATE SET revision=excluded.revision; END"),
        ),
        (
            "turn_changes_turns_insert".to_owned(),
            "CREATE TRIGGER turn_changes_turns_insert AFTER INSERT ON turns BEGIN INSERT INTO turn_touch VALUES(NEW.id); END".to_owned(),
        ),
        // A turn that moves to another conversation is removed from the one
        // it left.
        (
            "turn_changes_turns_update".to_owned(),
            format!(
                "CREATE TRIGGER turn_changes_turns_update AFTER UPDATE ON turns BEGIN INSERT INTO turn_touch VALUES(NEW.id); INSERT INTO turn_changes(conversation,turn,revision,removed) SELECT {},OLD.id,{NEXT},1 WHERE OLD.channel IS NOT NEW.channel OR OLD.thread IS NOT NEW.thread OR OLD.agent IS NOT NEW.agent ON CONFLICT(conversation,turn) DO UPDATE SET revision=excluded.revision,removed=1; END",
                conversation("OLD")
            ),
        ),
        (
            "turn_changes_turns_delete".to_owned(),
            format!(
                "CREATE TRIGGER turn_changes_turns_delete AFTER DELETE ON turns BEGIN INSERT INTO turn_changes(conversation,turn,revision,removed) VALUES({},OLD.id,{NEXT},1) ON CONFLICT(conversation,turn) DO UPDATE SET revision=excluded.revision,removed=1; END",
                conversation("OLD")
            ),
        ),
        // A delegated task shows whether anything in its thread needs the
        // owner, so a status there shows on every turn that sent work into it.
        (
            "turn_changes_turns_attention".to_owned(),
            "CREATE TRIGGER turn_changes_turns_attention AFTER UPDATE OF status,paused ON turns WHEN NEW.thread IS NOT NULL AND(NEW.status IS NOT OLD.status OR NEW.paused IS NOT OLD.paused) BEGIN INSERT INTO turn_touch SELECT r.turn FROM turns c JOIN agent_deliveries d ON d.turn=c.id JOIN agent_requests r ON r.id=d.request WHERE c.thread=NEW.thread; END".to_owned(),
        ),
        // A Chief of Staff handoff card shows its target turn's live status,
        // so status or pause transitions on the target turn touch the
        // dispatching turn.
        (
            "turn_changes_turns_vulp_handoffs".to_owned(),
            "CREATE TRIGGER turn_changes_turns_vulp_handoffs AFTER UPDATE OF status,paused ON turns WHEN NEW.status IS NOT OLD.status OR NEW.paused IS NOT OLD.paused BEGIN INSERT INTO turn_touch SELECT turn FROM vulp_handoffs WHERE target_turn=NEW.id; END".to_owned(),
        ),
    ];
    for source in SOURCES {
        let table = source.table;
        let rows = |row: &str| format!("SELECT {}", source.turns.replace("R.", &format!("{row}.")));
        // Whether anything in a thread needs the owner shows on every turn
        // that sent work into it.
        let needs_owner = matches!(
            table,
            "questions" | "composio_calls" | "harness_approvals" | "computer_waits"
        );
        let attention = |row: &str| {
            if needs_owner {
                format!(" INSERT INTO turn_touch SELECT r.turn FROM turns c JOIN agent_deliveries d ON d.turn=c.id JOIN agent_requests r ON r.id=d.request WHERE c.thread=(SELECT thread FROM turns WHERE id={row}.turn);")
            } else {
                String::new()
            }
        };
        objects.push((
            format!("turn_changes_{table}_insert"),
            format!(
                "CREATE TRIGGER turn_changes_{table}_insert AFTER INSERT ON {table} BEGIN INSERT INTO turn_touch {};{} END",
                rows("NEW"),
                attention("NEW")
            ),
        ));
        objects.push((
            format!("turn_changes_{table}_update"),
            format!(
                "CREATE TRIGGER turn_changes_{table}_update AFTER UPDATE ON {table}{} BEGIN INSERT INTO turn_touch {} UNION {};{} END",
                source
                    .shows
                    .map(|shows| format!(" WHEN {shows}"))
                    .unwrap_or_default(),
                rows("NEW"),
                rows("OLD"),
                attention("NEW")
            ),
        ));
        objects.push((
            format!("turn_changes_{table}_delete"),
            format!(
                "CREATE TRIGGER turn_changes_{table}_delete AFTER DELETE ON {table} BEGIN INSERT INTO turn_touch {};{} END",
                rows("OLD"),
                attention("OLD")
            ),
        ));
    }
    for reset in RESETS {
        let table = reset.table;
        let of = reset
            .columns
            .map(|columns| format!(" OF {columns}"))
            .unwrap_or_default();
        let when = reset
            .columns
            .map(|columns| {
                let changed = columns
                    .split(',')
                    .map(|column| format!("NEW.{column} IS NOT OLD.{column}"))
                    .collect::<Vec<_>>()
                    .join(" OR ");
                format!(" WHEN {changed}")
            })
            .unwrap_or_default();
        objects.push((
            format!("turn_changes_{table}_update"),
            format!("CREATE TRIGGER turn_changes_{table}_update AFTER UPDATE{of} ON {table}{when} BEGIN INSERT INTO turn_reset VALUES('{table}'); END"),
        ));
        objects.push((
            format!("turn_changes_{table}_delete"),
            format!("CREATE TRIGGER turn_changes_{table}_delete AFTER DELETE ON {table} BEGIN INSERT INTO turn_reset VALUES('{table}'); END"),
        ));
        if reset.columns.is_none() {
            objects.push((
                format!("turn_changes_{table}_insert"),
                format!("CREATE TRIGGER turn_changes_{table}_insert AFTER INSERT ON {table} BEGIN INSERT INTO turn_reset VALUES('{table}'); END"),
            ));
        }
    }
    objects
}
