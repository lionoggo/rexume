//! A pane's program that comes back as a line typed without Return: the plan from the `command` row
//! of the earlier instance, and the daemon's typing of it into the restored shell.

use std::path::Path;

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::json;

use super::pane::{self, Pane};
use super::{PANE_WAIT, Restorer, located, millis};
use crate::commands::capture::is_agent;
use crate::commands::{Shell, line};
use crate::rex::{CallError, Rex};
use crate::store::{Store, new_id, now_ms};

pub(super) struct Open {
    pub id: String,
    pub block: String,
    argv: Vec<String>,
    cwd: Option<String>,
    created_at: i64,
}

/// The pane's `command` row counts only while it describes the pane's foreground on the instance
/// the pane is recorded on: the row's process is the pane's foreground, and nothing exited.
/// Returns the program's name.
pub(super) fn plan(
    tx: &Transaction,
    instance: &str,
    block: &str,
    session_label: Option<&str>,
    at: i64,
) -> Result<Option<String>> {
    let name: Option<String> = tx
        .query_row(
            "SELECT name FROM command WHERE block_lineage = ?1",
            params![block],
            |row| row.get(0),
        )
        .optional()?;
    if name.is_none_or(|name| is_agent(&name)) {
        return Ok(None);
    }
    Ok(tx
        .query_row(
            "INSERT INTO command_restore (id, instance_id, block_lineage, session_label, name, argv, cwd,
               state, created_at)
             SELECT ?1, ?2, c.block_lineage, ?3, c.name, c.argv, c.cwd, 'planned', ?4
             FROM command c JOIN block b ON b.lineage = c.block_lineage
             WHERE c.block_lineage = ?5 AND c.instance_id = b.instance_id AND c.pid = b.fg_pid
               AND b.instance_id != ?2 AND b.last_exit IS NULL
             RETURNING name",
            params![new_id(), instance, session_label, at, block],
            |row| row.get(0),
        )
        .optional()?)
}

pub(super) fn open(conn: &Connection, instance: &str) -> Result<Vec<Open>> {
    let rows = conn
        .prepare(super::OPEN_COMMANDS)?
        .query_map(params![instance], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get::<_, String>(2)?,
                row.get(3)?,
                row.get(4)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    rows.into_iter()
        .map(|(id, block, argv, cwd, created_at)| {
            Ok(Open {
                id,
                block,
                argv: serde_json::from_str(&argv)?,
                cwd,
                created_at,
            })
        })
        .collect()
}

fn skip(store: &mut Store, pending: &Open, note: &str) -> Result<Option<i64>> {
    let tx = store.write()?;
    tx.execute(
        "UPDATE command_restore SET state = 'skipped', note = ?1 WHERE id = ?2 AND state = 'planned'",
        params![note, pending.id],
    )?;
    tx.commit()?;
    log::info!("command {}: skipped: {note}", pending.id);
    Ok(None)
}

/// The directory to change to first: the one the program ran in, unless the shell starts there or
/// it is gone.
fn directory<'a>(wanted: Option<&'a str>, shell: Option<&str>) -> Option<&'a str> {
    wanted.filter(|dir| shell != Some(dir) && Path::new(dir).is_dir())
}

impl Restorer {
    /// Types the line once the pane shows the shell Rex started at an empty prompt, as a restore
    /// does, and never runs it. The row is `typed` before the write and stays so: nothing in the
    /// shell confirms a line, and a write whose outcome is unknown is not repeated.
    pub(super) fn try_command(
        &mut self,
        rex: &mut Rex,
        store: &mut Store,
        instance: &str,
        pending: &Open,
    ) -> Result<Option<i64>> {
        let until = pending.created_at + millis(PANE_WAIT);
        let now = now_ms();
        if self.unchanged(store, &pending.block, until, now)? {
            return Ok(Some(until));
        }
        let Some((session, live)) = located(rex, store, instance, &pending.block)? else {
            return skip(store, pending, "the pane closed");
        };
        let (shell, shell_cwd) = match pane::read(rex, &session, &live)? {
            Pane::Shell { shell, cwd, .. } => (shell, cwd),
            Pane::Gone => return skip(store, pending, "the pane closed"),
            Pane::Busy(reason) if now >= until => return skip(store, pending, &reason),
            Pane::Busy(reason) => {
                let tx = store.write()?;
                tx.execute(
                    "UPDATE command_restore SET note = ?1 WHERE id = ?2 AND state = 'planned'",
                    params![reason, pending.id],
                )?;
                tx.commit()?;
                return Ok(Some(until));
            }
        };
        let Some(kind) = Shell::from_name(&shell) else {
            return skip(
                store,
                pending,
                &format!(
                    "the pane's shell is {shell}, and Rexume types command lines into zsh, bash, and fish"
                ),
            );
        };
        let cd = directory(pending.cwd.as_deref(), shell_cwd.as_deref());
        let Some(text) = line(kind, cd, &pending.argv) else {
            return skip(
                store,
                pending,
                "the command line holds a character that is not text",
            );
        };
        let tx = store.write()?;
        let marked = tx.execute(
            "UPDATE command_restore SET state = 'typed', typed_at = ?1, note = NULL
             WHERE id = ?2 AND state = 'planned'",
            params![now_ms(), pending.id],
        )?;
        tx.commit()?;
        if marked == 0 {
            return Ok(None);
        }
        log::info!("command {}: typing its line into pane {live}", pending.id);
        match rex.block_method_with(&session, &live, "write", &json!({ "data": text })) {
            Ok(_) | Err(CallError::Unknown(_)) => {}
            Err(e @ (CallError::Unsent(_) | CallError::Rejected { .. })) => {
                let tx = store.write()?;
                tx.execute(
                    "UPDATE command_restore SET state = 'failed', typed_at = NULL, note = ?1
                     WHERE id = ?2 AND state = 'typed'",
                    params![e.reason(), pending.id],
                )?;
                tx.commit()?;
                log::warn!("command {}: the server refused the line", pending.id);
            }
        }
        Ok(None)
    }
}
