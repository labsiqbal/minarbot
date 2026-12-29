use super::*;

/// Three members of one project, saved by a version that granted GitHub access
/// member by member.
fn before(github: bool, grants: &[(&str, &str)]) -> crate::db::Result<Connection> {
    let db = Connection::open_in_memory()?;
    db.execute_batch(
        "PRAGMA foreign_keys=ON;
         CREATE TABLE agents(id TEXT PRIMARY KEY) STRICT;
         CREATE TABLE local_projects(id TEXT PRIMARY KEY,archived INTEGER NOT NULL DEFAULT 0,deleted INTEGER NOT NULL DEFAULT 0) STRICT;
         CREATE TABLE local_project_members(project TEXT NOT NULL,agent TEXT NOT NULL,write INTEGER NOT NULL) STRICT;
         CREATE TABLE project_environment(project TEXT NOT NULL,name TEXT NOT NULL,ciphertext TEXT NOT NULL) STRICT;
         INSERT INTO agents VALUES('editor'),('reader'),('late');
         INSERT INTO local_projects(id) VALUES('p');
         INSERT INTO local_project_members VALUES('p','editor',1),('p','reader',0),('p','late',1);",
    )?;
    initialize(&db)?;
    db.execute(
        "INSERT INTO project_development VALUES('p','team/app','main',?,1,'agents/',1,0)",
        [github],
    )?;
    for (agent, git) in grants {
        db.execute(
            "INSERT INTO project_developers VALUES('p',?,?)",
            [agent, git],
        )?;
    }
    initialize(&db)?;
    Ok(db)
}

/// What each member may do: push, read or nothing.
fn after(db: &Connection) -> crate::db::Result<Vec<&'static str>> {
    ["editor", "reader", "late"]
        .into_iter()
        .map(|agent| {
            let access = access(db, "p", agent).map_err(|error| error.message)?;
            Ok(match access {
                Some(access) if access.allows_git("team/app", true) => "push",
                Some(access) if access.allows_git("team/app", false) => "read",
                _ => "none",
            })
        })
        .collect()
}

#[test]
fn an_update_keeps_every_grant_and_gives_nobody_more() -> crate::db::Result<()> {
    let db = before(true, &[("editor", "write"), ("reader", "read")])?;
    assert_eq!(after(&db)?, ["push", "read", "none"]);
    let db = before(
        true,
        &[("editor", "read"), ("reader", "off"), ("late", "write")],
    )?;
    assert_eq!(after(&db)?, ["read", "none", "push"]);
    // Only the member the owner had turned off is left.
    let db = before(true, &[("editor", "off")])?;
    assert_eq!(after(&db)?, ["none", "none", "none"]);

    // Replacing the token turned GitHub off, not what the owner had chosen.
    let db = before(false, &[("editor", "write"), ("reader", "off")])?;
    assert_eq!(after(&db)?, ["none", "none", "none"]);
    db.execute_batch("UPDATE project_development SET github=1")?;
    assert_eq!(after(&db)?, ["push", "none", "none"]);

    // GitHub was never on: once it is, each role decides.
    let db = before(false, &[("editor", "off"), ("reader", "off")])?;
    assert_eq!(after(&db)?, ["none", "none", "none"]);
    db.execute_batch("UPDATE project_development SET github=1")?;
    assert_eq!(after(&db)?, ["push", "read", "push"]);
    // The old grants are read once.
    initialize(&db)?;
    assert_eq!(after(&db)?, ["push", "read", "push"]);
    Ok(())
}

#[test]
fn a_limit_outlasts_the_membership_and_the_role() -> crate::db::Result<()> {
    let db = before(false, &[])?;
    db.execute_batch(
        "UPDATE project_development SET github=1;
         INSERT INTO project_developers VALUES('p','editor','read'),('p','late','off');
         DELETE FROM local_project_members;",
    )?;
    assert_eq!(after(&db)?, ["none", "none", "none"]);
    db.execute_batch(
        "INSERT INTO local_project_members VALUES('p','editor',1),('p','reader',1),('p','late',1)",
    )?;
    assert_eq!(after(&db)?, ["read", "push", "none"]);
    Ok(())
}
