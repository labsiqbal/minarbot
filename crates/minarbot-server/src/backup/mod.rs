//! Workspace backups: one file the owner can copy, holding the database, the
//! keys that read its stored secrets (sealed under a passphrase) and the
//! folders Minarbot manages for agents. `docs/backup.md` describes the file.

pub mod archive;
pub mod clear;
pub mod folders;
pub mod http;
pub mod keys;
pub mod passphrase;
pub mod restore;
pub mod seal;
