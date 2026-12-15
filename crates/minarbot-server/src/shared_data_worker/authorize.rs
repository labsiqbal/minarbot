//! What a request's statement may do, decided as SQLite prepares it.
//!
//! Every table belongs to the agent that created it. A statement may read any
//! table in the main database, but it may change, index or drop only tables
//! its owner created; an administrator may drop any table. The worker's own
//! `minarbot_` tables, SQLite's `sqlite_` names, other databases, pragmas,
//! transactions, views, triggers, virtual tables and extensions are refused.
//! A read-only request may only read.

use crate::sync::Mutex;
use rusqlite::{
    ffi,
    hooks::{AuthAction, AuthContext, Authorization},
};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

/// SQLite folds only ASCII letters when it compares names.
pub(super) fn identifier(name: &str) -> String {
    name.to_ascii_lowercase()
}

/// Whether a JSON value counts as set.
pub(super) fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|n| n != 0.0),
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(items)) => !items.is_empty(),
        Some(Value::Object(entries)) => !entries.is_empty(),
    }
}

/// Who asks, and what the database held before the statement.
pub(super) struct Authority {
    pub(super) owner: Value,
    pub(super) admin: bool,
    pub(super) readonly: bool,
    /// Table owners by folded table name.
    pub(super) owners: HashMap<String, String>,
    /// Each index's table by folded index name.
    pub(super) indexes: HashMap<String, String>,
    /// Folded names of tables this statement creates.
    pub(super) created: HashSet<String>,
    /// Whether the statement was allowed a change.
    pub(super) changed: bool,
}

impl Authority {
    fn permitted(&self, table: Option<&str>) -> bool {
        let Some(table) = table.filter(|t| !t.is_empty()) else {
            return false;
        };
        let table = identifier(table);
        let owned = match self.owners.get(&table) {
            Some(owner) => self.owner.as_str() == Some(owner),
            None => self.owner.is_null(),
        };
        self.admin || owned || self.created.contains(&table)
    }

    /// The decision for one action, with SQLite's action code and arguments.
    pub(super) fn decide(
        &mut self,
        action: i32,
        first: Option<&str>,
        second: Option<&str>,
        database: Option<&str>,
    ) -> bool {
        let protected = |name: Option<&str>| {
            name.is_some_and(|n| !n.is_empty() && identifier(n).starts_with("minarbot_"))
        };
        if database == Some("temp")
            && first == Some("sqlite_temp_master")
            && matches!(action, ffi::SQLITE_READ | ffi::SQLITE_UPDATE)
        {
            return true;
        }
        if !matches!(database, None | Some("main")) || protected(first) {
            return false;
        }
        match action {
            ffi::SQLITE_SELECT | ffi::SQLITE_RECURSIVE | ffi::SQLITE_READ => return true,
            ffi::SQLITE_FUNCTION => {
                return second.is_some_and(|name| name.to_lowercase() != "load_extension")
            }
            _ => {}
        }
        if self.readonly {
            return false;
        }
        match action {
            ffi::SQLITE_CREATE_TABLE => {
                let Some(name) = first.filter(|n| !n.is_empty()) else {
                    return false;
                };
                if name.chars().count() > 128 || identifier(name).starts_with("sqlite_") {
                    return false;
                }
                self.created.insert(identifier(name));
            }
            ffi::SQLITE_DROP_TABLE
            | ffi::SQLITE_CREATE_INDEX
            | ffi::SQLITE_DROP_INDEX
            | ffi::SQLITE_ALTER_TABLE => {
                let table = if action == ffi::SQLITE_DROP_TABLE {
                    first
                } else {
                    second
                };
                if !self.permitted(table) {
                    return false;
                }
                if action == ffi::SQLITE_CREATE_INDEX {
                    let (Some(index), Some(table)) = (first, table) else {
                        return false;
                    };
                    self.indexes.insert(identifier(index), table.to_owned());
                }
            }
            ffi::SQLITE_REINDEX => {
                let Some(index) = first else {
                    return false;
                };
                let table = self.indexes.get(&identifier(index)).cloned();
                if !self.permitted(table.as_deref()) {
                    return false;
                }
            }
            ffi::SQLITE_INSERT | ffi::SQLITE_UPDATE | ffi::SQLITE_DELETE => {}
            _ => return false,
        }
        self.changed = true;
        true
    }
}

/// SQLite's action code and arguments for an action. Actions the rules
/// never allow map to a code no rule allows.
fn raw<'a>(action: AuthAction<'a>) -> (i32, Option<&'a str>, Option<&'a str>) {
    match action {
        AuthAction::Unknown { code, arg1, arg2 } => (code, arg1, arg2),
        AuthAction::Select => (ffi::SQLITE_SELECT, None, None),
        AuthAction::Recursive => (ffi::SQLITE_RECURSIVE, None, None),
        AuthAction::Read {
            table_name,
            column_name,
        } => (ffi::SQLITE_READ, Some(table_name), Some(column_name)),
        AuthAction::Update {
            table_name,
            column_name,
        } => (ffi::SQLITE_UPDATE, Some(table_name), Some(column_name)),
        AuthAction::Insert { table_name } => (ffi::SQLITE_INSERT, Some(table_name), None),
        AuthAction::Delete { table_name } => (ffi::SQLITE_DELETE, Some(table_name), None),
        AuthAction::Function { function_name } => (ffi::SQLITE_FUNCTION, None, Some(function_name)),
        AuthAction::CreateTable { table_name } => {
            (ffi::SQLITE_CREATE_TABLE, Some(table_name), None)
        }
        AuthAction::DropTable { table_name } => (ffi::SQLITE_DROP_TABLE, Some(table_name), None),
        AuthAction::CreateIndex {
            index_name,
            table_name,
        } => (ffi::SQLITE_CREATE_INDEX, Some(index_name), Some(table_name)),
        AuthAction::DropIndex {
            index_name,
            table_name,
        } => (ffi::SQLITE_DROP_INDEX, Some(index_name), Some(table_name)),
        AuthAction::AlterTable {
            database_name,
            table_name,
        } => (
            ffi::SQLITE_ALTER_TABLE,
            Some(database_name),
            Some(table_name),
        ),
        AuthAction::Reindex { index_name } => (ffi::SQLITE_REINDEX, Some(index_name), None),
        _ => (-1, None, None),
    }
}

/// The authorizer SQLite calls for each action of a statement it prepares.
pub(super) fn authorizer(
    authority: Arc<Mutex<Authority>>,
) -> impl for<'r> FnMut(AuthContext<'r>) -> Authorization + Send + 'static {
    move |context: AuthContext<'_>| {
        let (action, first, second) = raw(context.action);
        if authority
            .lock()
            .decide(action, first, second, context.database_name)
        {
            Authorization::Allow
        } else {
            Authorization::Deny
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn authority(owner: Value) -> Authority {
        Authority {
            owner,
            admin: false,
            readonly: false,
            owners: HashMap::from([("notes".to_owned(), "a".to_owned())]),
            indexes: HashMap::from([("notes_i".to_owned(), "Notes".to_owned())]),
            created: HashSet::new(),
            changed: false,
        }
    }

    #[test]
    fn an_action_sqlite_reports_without_its_arguments_is_still_decided() {
        let mut a = authority(json!("a"));
        assert!(a.decide(ffi::SQLITE_READ, Some("t"), None, Some("main")));
        assert!(!a.decide(ffi::SQLITE_FUNCTION, None, None, None));
        assert!(!a.decide(ffi::SQLITE_REINDEX, None, None, Some("main")));
        assert!(a.decide(ffi::SQLITE_REINDEX, Some("NOTES_I"), None, Some("main")));
        assert!(!a.decide(-1, None, None, None));
        assert!(a.changed);
    }

    #[test]
    fn a_table_without_an_owner_belongs_to_a_request_without_one() {
        assert!(authority(Value::Null).permitted(Some("loose")));
        assert!(!authority(json!("a")).permitted(Some("loose")));
        assert!(!authority(Value::Null).permitted(Some("notes")));
        assert!(!authority(json!(1)).permitted(Some("notes")));
    }

    #[test]
    fn truth_follows_json_emptiness() {
        for value in [
            json!(null),
            json!(false),
            json!(0),
            json!(0.0),
            json!(""),
            json!([]),
            json!({}),
        ] {
            assert!(!truthy(Some(&value)), "{value}");
        }
        for value in [
            json!(true),
            json!(1),
            json!(-0.5),
            json!("x"),
            json!([0]),
            json!({"a": 0}),
        ] {
            assert!(truthy(Some(&value)), "{value}");
        }
    }
}
