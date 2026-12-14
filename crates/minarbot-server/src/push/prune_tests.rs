use super::*;

struct Folder(std::path::PathBuf);
impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A question still unanswered after the event retention is pushed once: its
/// event is kept while it waits, and forgotten once it is answered.
#[test]
fn a_question_waiting_past_the_retention_is_not_pushed_again() -> Result<()> {
    let folder =
        Folder(std::env::temp_dir().join(format!("minarbot-push-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&folder.0).map_err(|_| Failure::storage())?;
    let database = crate::db::open(&folder.0.join("state.sqlite"), false, 0)
        .map_err(|_| Failure::storage())?;
    crate::initialize_local(&database).map_err(|_| Failure::storage())?;
    let db = &database.connection;
    db.execute_batch(
        "INSERT INTO agents(id,name,model,instructions) VALUES ('a','Ada','model','');
         INSERT INTO turns(id,agent,text,status,created,paused) VALUES ('ask','a','Ask','queued','2026-01-01',1);
         INSERT INTO questions(id,turn,call_id,call,prompt,choices,after_output,after_action)
              VALUES ('q','ask','call','{}','Which?','[]',0,0);",
    )?;
    let pending = |db: &Connection| -> Result<Vec<String>> {
        Ok(all(db, PENDING, [])?
            .iter()
            .map(|row| pending(row).key)
            .collect())
    };
    let key = "question:ask:q";
    assert_eq!(pending(db)?, [key]);
    db.execute("INSERT INTO push_events(key,created) VALUES(?,0)", [key])?;
    db.execute(
        "INSERT INTO push_events(key,created) VALUES('finished:old',0)",
        [],
    )?;
    prune_before(db, 1)?;
    let kept = |db: &Connection| -> Result<Vec<String>> {
        Ok(all(db, "SELECT key FROM push_events ORDER BY key", [])?
            .iter()
            .map(|row| string(row, "key").to_owned())
            .collect())
    };
    assert_eq!(kept(db)?, [key]);
    assert!(
        pending(db)?.is_empty(),
        "the waiting question would be pushed again"
    );
    db.execute("UPDATE questions SET answer='Blue'", [])?;
    prune_before(db, 1)?;
    assert!(kept(db)?.is_empty());
    Ok(())
}
