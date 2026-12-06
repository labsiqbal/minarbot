use super::Result;
use rusqlite::Connection;

/// Create the table that binds a device's local folders to projects.
pub fn initialize(db: &Connection) -> Result<()> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS device_resource_bindings(binding_id TEXT PRIMARY KEY, project_id TEXT NOT NULL, directory TEXT NOT NULL, write INTEGER NOT NULL CHECK(write IN(0,1)), revision INTEGER NOT NULL CHECK(revision>0), deleted INTEGER NOT NULL CHECK(deleted IN(0,1))) STRICT;")?;
    Ok(())
}
