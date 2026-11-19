use anyhow::{Result, bail};
use rusqlite::{Connection, Transaction, params};

use super::line::typeable;

const IGNORED: &str = "the program is ignored";
const OFF: &str = "command restore is off";

pub(crate) fn enabled(conn: &Connection) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT COALESCE((SELECT enabled FROM command_setting WHERE id = 1), 1)",
        [],
        |row| row.get(0),
    )?)
}

pub(crate) fn is_ignored(conn: &Connection, name: &str) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM command_ignore WHERE name = ?1)",
        params![name],
        |row| row.get(0),
    )?)
}

pub(crate) fn ignored(conn: &Connection) -> Result<Vec<String>> {
    Ok(conn
        .prepare("SELECT name FROM command_ignore ORDER BY name")?
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}

/// A program's file name, as `command.name` holds it: the match is on the file name alone, never on
/// a path or a pattern.
pub(crate) fn validate(name: &str) -> Result<()> {
    if name.is_empty() || name.contains('/') || !typeable(name) {
        bail!("`{name}` is not a program's file name, such as `ssh`");
    }
    Ok(())
}

/// Turning it off also forgets what was recorded and leaves no planned line to type.
pub(crate) fn set_enabled(tx: &Transaction, on: bool) -> Result<()> {
    if on {
        tx.execute("DELETE FROM command_setting WHERE id = 1", [])?;
        return Ok(());
    }
    tx.execute(
        "INSERT INTO command_setting (id, enabled) VALUES (1, 0)
         ON CONFLICT (id) DO UPDATE SET enabled = 0",
        [],
    )?;
    tx.execute("DELETE FROM command", [])?;
    tx.execute(
        "UPDATE command_restore SET state = 'skipped', note = ?1 WHERE state = 'planned'",
        params![OFF],
    )?;
    Ok(())
}

/// Forgets what was recorded for the program, so that its command line, which can hold a secret,
/// is no longer kept.
pub(crate) fn ignore(tx: &Transaction, name: &str) -> Result<()> {
    validate(name)?;
    tx.execute(
        "INSERT INTO command_ignore (name) VALUES (?1) ON CONFLICT DO NOTHING",
        params![name],
    )?;
    tx.execute("DELETE FROM command WHERE name = ?1", params![name])?;
    tx.execute(
        "UPDATE command_restore SET state = 'skipped', note = ?2 WHERE state = 'planned' AND name = ?1",
        params![name, IGNORED],
    )?;
    Ok(())
}

/// Whether the name was ignored.
pub(crate) fn unignore(tx: &Transaction, name: &str) -> Result<bool> {
    validate(name)?;
    Ok(tx.execute("DELETE FROM command_ignore WHERE name = ?1", params![name])? == 1)
}
