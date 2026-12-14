use crate::{db, web::Failure};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use subtle::ConstantTimeEq;

type Result<T> = std::result::Result<T, Failure>;

const CODE_TTL: i64 = 120_000;
/// Wrong codes one caller may enter for one challenge.
const WRONG_PER_CALLER: i64 = 5;
/// Callers one challenge counts wrong codes for; past this, new callers wait
/// for a new code. Together with the per-caller limit it bounds the guesses
/// one six-digit code can ever take at 80.
const CALLERS: i64 = 16;
pub const COOKIE_AGE: i64 = 31_536_000_000;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Device {
    pub id: String,
    pub name: String,
    pub last_seen: i64,
}

pub fn initialize(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(include_str!("device-pairing.sql"))
}

pub fn required(db: &Connection) -> Result<bool> {
    Ok(db.query_row(
        "SELECT coalesce((SELECT required FROM browser_pairing_settings WHERE id=1),0)",
        [],
        |row| row.get(0),
    )?)
}

pub fn set_required(db: &Connection, required: bool) -> Result<()> {
    db.execute(
        "INSERT INTO browser_pairing_settings VALUES(1,?) ON CONFLICT(id) DO UPDATE SET required=excluded.required",
        [required],
    )?;
    Ok(())
}

pub fn devices(db: &Connection, now: i64) -> Result<Vec<Device>> {
    let mut statement = db.prepare(
        "SELECT id,name,last_seen FROM browser_devices WHERE expires_at>? ORDER BY last_seen DESC,id",
    )?;
    let rows = statement.query_map([now], |row| {
        Ok(Device {
            id: row.get(0)?,
            name: row.get(1)?,
            last_seen: row.get(2)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub fn revoke(db: &Connection, id: &str) -> Result<()> {
    db.execute("DELETE FROM browser_devices WHERE id=?", [id])?;
    Ok(())
}

pub fn device(db: &Connection, hash: &str, now: i64, seen: bool) -> Result<Option<String>> {
    let device: Option<(String, i64)> = db
        .query_row(
            "SELECT id,last_seen FROM browser_devices WHERE token_hash=? AND expires_at>?",
            params![hash, now],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    if let Some((id, last_seen)) = device {
        if seen && now - last_seen >= 60_000 {
            db.execute(
                "UPDATE browser_devices SET last_seen=? WHERE id=?",
                params![now, id],
            )?;
        }
        Ok(Some(id))
    } else {
        Ok(None)
    }
}

pub fn issue(db: &Connection, origin: &str, now: i64) -> Result<(String, i64)> {
    let code = loop {
        let mut bytes = [0; 4];
        getrandom::getrandom(&mut bytes).map_err(|_| Failure::storage())?;
        let value = u32::from_ne_bytes(bytes);
        if value < u32::MAX / 1_000_000 * 1_000_000 {
            break format!("{:06}", value % 1_000_000);
        }
    };
    let expiry = now + CODE_TTL;
    db.execute(
        "INSERT OR REPLACE INTO browser_pairing_challenge(id,origin,code,expires_at) VALUES(1,?,?,?)",
        params![origin, code, expiry],
    )?;
    db.execute("DELETE FROM browser_pairing_attempts", [])?;
    Ok((code, expiry))
}

fn invalid_code() -> Failure {
    Failure::new(401, "pairing_code_invalid", "Code is invalid or expired.")
}

/// Pairs a device when `code` matches the current challenge. Each caller may
/// enter five wrong codes per challenge, so one caller's mistakes never lock
/// out another.
pub fn redeem(
    db: &Connection,
    origin: &str,
    caller: &str,
    code: &str,
    name: &str,
    now: i64,
) -> Result<String> {
    if code.len() != 6 || !code.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(Failure::new(
            400,
            "pairing_code_format",
            "Enter a six-digit code.",
        ));
    }
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 64 || name.chars().any(char::is_control) {
        return Err(Failure::new(
            400,
            "device_name_invalid",
            "Enter a device name of 1 to 64 characters.",
        ));
    }
    let transaction = db.unchecked_transaction()?;
    let expected: String = transaction
        .query_row(
            "SELECT code FROM browser_pairing_challenge WHERE id=1 AND origin=? AND expires_at>?",
            params![origin, now],
            |row| row.get(0),
        )
        .optional()?
        .ok_or_else(invalid_code)?;
    let wrong: Option<i64> = transaction
        .query_row(
            "SELECT wrong FROM browser_pairing_attempts WHERE caller=?",
            [caller],
            |row| row.get(0),
        )
        .optional()?;
    let full = wrong.is_none()
        && transaction.query_row("SELECT count(*) FROM browser_pairing_attempts", [], |row| {
            row.get::<_, i64>(0)
        })? >= CALLERS;
    if full || wrong.is_some_and(|wrong| wrong >= WRONG_PER_CALLER) {
        return Err(Failure::new(
            429,
            "pairing_rate_limited",
            "Too many attempts. Create a new code.",
        ));
    }
    if !bool::from(expected.as_bytes().ct_eq(code.as_bytes())) {
        transaction.execute(
            "INSERT INTO browser_pairing_attempts VALUES(?,1) ON CONFLICT(caller) DO UPDATE SET wrong=wrong+1",
            [caller],
        )?;
        transaction.commit()?;
        return Err(invalid_code());
    }
    let mut secret = [0; 32];
    getrandom::getrandom(&mut secret).map_err(|_| Failure::storage())?;
    let token = URL_SAFE_NO_PAD.encode(secret);
    transaction.execute(
        "INSERT INTO browser_devices VALUES(?,?,?,?,?)",
        params![
            uuid::Uuid::new_v4().to_string(),
            name,
            db::digest(&token),
            now,
            now + COOKIE_AGE
        ],
    )?;
    transaction.execute("DELETE FROM browser_pairing_challenge WHERE id=1", [])?;
    transaction.execute("DELETE FROM browser_pairing_attempts", [])?;
    transaction.commit()?;
    Ok(token)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> Result<Connection> {
        let db = Connection::open_in_memory()?;
        initialize(&db)?;
        Ok(db)
    }

    const ORIGIN: &str = "https://minarbot.example";
    const PHONE: &str = "100.64.0.2";

    fn status<T>(result: Result<T>) -> Option<u16> {
        result.err().map(|failure| failure.status)
    }

    #[test]
    fn off_by_default_and_migration_preserves_setting() -> Result<()> {
        let db = setup()?;
        assert!(!required(&db)?);
        set_required(&db, true)?;
        initialize(&db)?;
        assert!(required(&db)?);
        Ok(())
    }

    #[test]
    fn code_expires_at_two_minutes_and_is_bound_to_origin() -> Result<()> {
        let db = setup()?;
        let (code, expires) = issue(&db, ORIGIN, 10)?;
        assert_eq!(expires, 120_010);
        assert_eq!(
            status(redeem(
                &db,
                "https://other.example",
                PHONE,
                &code,
                "Phone",
                11
            )),
            Some(401)
        );
        assert_eq!(
            status(redeem(&db, ORIGIN, PHONE, &code, "Phone", expires)),
            Some(401)
        );
        Ok(())
    }

    #[test]
    fn code_is_single_use_and_device_can_be_revoked() -> Result<()> {
        let db = setup()?;
        let (code, _) = issue(&db, ORIGIN, 0)?;
        let token = redeem(&db, ORIGIN, PHONE, &code, "Phone", 1)?;
        assert_eq!(
            status(redeem(&db, ORIGIN, PHONE, &code, "Other phone", 2)),
            Some(401)
        );
        assert!(device(&db, &token, 2, false)?.is_none());
        let hash = db::digest(&token);
        let id = device(&db, &hash, 70_000, true)?.ok_or_else(Failure::storage)?;
        let list = devices(&db, 70_000)?;
        assert_eq!(list[0].name, "Phone");
        assert_eq!(list[0].last_seen, 70_000);
        revoke(&db, &id)?;
        assert!(device(&db, &hash, 70_001, false)?.is_none());
        Ok(())
    }

    #[test]
    fn a_callers_wrong_codes_do_not_block_another_caller() -> Result<()> {
        let db = setup()?;
        let (code, _) = issue(&db, ORIGIN, 0)?;
        let wrong = if code == "000000" { "000001" } else { "000000" };
        for _ in 0..20 {
            redeem(&db, ORIGIN, "100.64.0.9", wrong, "Laptop", 1).ok();
        }
        assert_eq!(
            status(redeem(&db, ORIGIN, "100.64.0.9", &code, "Laptop", 1)),
            Some(429)
        );
        assert!(redeem(&db, ORIGIN, PHONE, &code, "Phone", 1).is_ok());
        Ok(())
    }

    #[test]
    fn a_code_takes_a_bounded_number_of_guesses_from_any_number_of_callers() -> Result<()> {
        let db = setup()?;
        let (code, _) = issue(&db, ORIGIN, 0)?;
        let wrong = if code == "000000" { "000001" } else { "000000" };
        let mut guesses = 0;
        for caller in 0..100 {
            for _ in 0..10 {
                if status(redeem(
                    &db,
                    ORIGIN,
                    &format!("100.64.1.{caller}"),
                    wrong,
                    "Laptop",
                    1,
                )) == Some(401)
                {
                    guesses += 1;
                }
            }
        }
        assert_eq!(guesses, CALLERS * WRONG_PER_CALLER);
        Ok(())
    }

    #[test]
    fn five_failed_attempts_lock_code() -> Result<()> {
        let db = setup()?;
        let (code, _) = issue(&db, ORIGIN, 0)?;
        let wrong = if code == "000000" { "000001" } else { "000000" };
        for _ in 0..5 {
            assert_eq!(
                status(redeem(&db, ORIGIN, PHONE, wrong, "Phone", 1)),
                Some(401)
            );
        }
        assert_eq!(
            status(redeem(&db, ORIGIN, PHONE, &code, "Phone", 1)),
            Some(429)
        );
        let (replacement, _) = issue(&db, ORIGIN, 2)?;
        assert!(redeem(&db, ORIGIN, PHONE, &replacement, "Phone", 3).is_ok());
        Ok(())
    }
}
