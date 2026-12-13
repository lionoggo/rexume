//! The panes `task run` creates before their tasks exist. The client records the creation before
//! making it, so that one it leaves unregistered, by dying or failing, is closed by the daemon once
//! the client has exited, instead of waiting unseen in a detached pane.

use anyhow::{Context, Result};
use rusqlite::{Transaction, params};
use serde_json::{Value, json};

use crate::proc;
use crate::rex::{CallError, Rex, require_str};
use crate::store::{Store, new_id, now_ms};
use crate::task::Interest;

/// The first Rex API revision whose creation methods take an `idempotency_key`; an earlier server
/// ignores the key and creates on every call.
pub(in crate::task) const IDEMPOTENCY_REVISION: i64 = 26;

/// Commits the creation `task run` is about to make, before it makes it.
pub(super) fn begin(
    store: &mut Store,
    id: &str,
    instance: &str,
    session: &str,
    method: &str,
    params: &Value,
) -> Result<()> {
    let tx = store.write()?;
    tx.execute(
        "INSERT INTO run_launch
           (id, client_pid, instance_id, session_id, method, params, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            id,
            i64::from(std::process::id()),
            instance,
            session,
            method,
            params.to_string(),
            now_ms()
        ],
    )?;
    tx.commit()?;
    Ok(())
}

/// A new launch's ID and the idempotency key its creation call carries.
pub(super) fn new_launch() -> (String, String) {
    let id = new_id();
    let key = format!("rexume-task-run-{id}");
    (id, key)
}

pub(super) fn created(
    store: &mut Store,
    id: &str,
    block: &str,
    window: Option<&str>,
) -> Result<()> {
    let tx = store.write()?;
    record_created(&tx, id, block, window)?;
    tx.commit()?;
    Ok(())
}

/// Forgets a launch whose pane is registered, which the registration does in its own transaction,
/// or known to be closed or never created.
pub(in crate::task) fn forget(tx: &Transaction, id: &str) -> Result<()> {
    tx.execute("DELETE FROM run_launch WHERE id = ?1", params![id])?;
    Ok(())
}

pub(super) fn forget_now(store: &mut Store, id: &str) -> Result<()> {
    let tx = store.write()?;
    forget(&tx, id)?;
    tx.commit()?;
    Ok(())
}

fn record_created(tx: &Transaction, id: &str, block: &str, window: Option<&str>) -> Result<()> {
    tx.execute(
        "UPDATE run_launch SET state = 'created', block_id = ?2, window_id = ?3, note = NULL
         WHERE id = ?1",
        params![id, block, window],
    )?;
    Ok(())
}

/// The pane, and for a window the window, a creation's reply names.
pub(super) fn created_ids(method: &str, reply: &Value) -> Result<(String, Option<String>)> {
    if method == "session.new_window" {
        let window = require_str(reply, "/window_id")?;
        let block = reply
            .pointer("/block_ids/0")
            .and_then(Value::as_str)
            .context("the new window has no pane")?
            .to_owned();
        Ok((block, Some(window)))
    } else {
        Ok((require_str(reply, "/block_id")?, None))
    }
}

struct Left {
    id: String,
    client_pid: i64,
    instance: String,
    session: String,
    method: String,
    params: String,
    state: String,
    block: Option<String>,
    window: Option<String>,
}

/// Closes the panes of launches whose client exited without registering them. A launch whose client
/// still runs is its client's, whose exit wakes the daemon. Returns whether one is left to try
/// again, because a Rex call's outcome is unknown.
pub(in crate::task) fn settle(
    rex: &mut Rex,
    store: &mut Store,
    instance: &str,
    interest: &mut Interest,
) -> Result<bool> {
    let left: Vec<Left> = store
        .conn()
        .prepare_cached(
            "SELECT id, client_pid, instance_id, session_id, method, params, state, block_id,
               window_id
             FROM run_launch WHERE state != 'unknown'",
        )?
        .query_map([], |row| {
            Ok(Left {
                id: row.get(0)?,
                client_pid: row.get(1)?,
                instance: row.get(2)?,
                session: row.get(3)?,
                method: row.get(4)?,
                params: row.get(5)?,
                state: row.get(6)?,
                block: row.get(7)?,
                window: row.get(8)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    let mut again = false;
    for launch in left {
        if proc::alive(launch.client_pid) {
            interest.pids.insert(launch.client_pid);
            continue;
        }
        match close_left(rex, store, instance, &launch) {
            Ok(done) => again |= !done,
            Err(e) => {
                log::warn!("launch {}: failed to close its pane: {e:#}", launch.id);
                again = true;
            }
        }
    }
    Ok(again)
}

/// Returns whether the launch is settled: closed, never created, or given up as `unknown`.
fn close_left(rex: &mut Rex, store: &mut Store, instance: &str, launch: &Left) -> Result<bool> {
    if launch.instance != instance {
        give_up(
            store,
            &launch.id,
            "the Rex server restarted before the pane was closed",
        )?;
        return Ok(true);
    }
    let (block, window) = match (&launch.state[..], &launch.block) {
        ("created", Some(block)) => (block.clone(), launch.window.clone()),
        _ => match learn(rex, store, launch)? {
            Some(ids) => ids,
            None => return Ok(true),
        },
    };
    let (method, params) = match &window {
        Some(window) => (
            "session.close_window",
            json!({ "session_id": launch.session, "window_id": window }),
        ),
        None => (
            "block.close",
            json!({ "session_id": launch.session, "block_id": block }),
        ),
    };
    match rex.call(method, &params) {
        Ok(_) => {}
        Err(error) if error.not_found() => {}
        Err(error @ (CallError::Unknown(_) | CallError::Unsent(_))) => {
            note(store, &launch.id, &error.to_string())?;
            return Ok(false);
        }
        Err(error) => {
            give_up(store, &launch.id, &format!("closing pane {block}: {error}"))?;
            return Ok(true);
        }
    }
    log::info!(
        "launch {}: closed pane {block}, which no task registered",
        launch.id
    );
    forget_now(store, &launch.id)?;
    Ok(true)
}

/// Makes a creation whose reply was lost again with its key, which Rex answers with the first
/// reply instead of creating again, to learn the pane. `None` once the launch is settled without
/// one.
fn learn(
    rex: &mut Rex,
    store: &mut Store,
    launch: &Left,
) -> Result<Option<(String, Option<String>)>> {
    let status = rex.call("server.status", &json!({}))?;
    let revision = status.pointer("/api_revision").and_then(Value::as_i64);
    if revision.is_none_or(|r| r < IDEMPOTENCY_REVISION) {
        give_up(
            store,
            &launch.id,
            "whether Rex created the pane is unknown, and this Rex server cannot retry it safely",
        )?;
        return Ok(None);
    }
    let params: Value = serde_json::from_str(&launch.params)?;
    match rex.call(&launch.method, &params) {
        Ok(reply) => {
            let (block, window) = created_ids(&launch.method, &reply)?;
            created(store, &launch.id, &block, window.as_deref())?;
            Ok(Some((block, window)))
        }
        // A refused retry shows the first call created nothing, since Rex would have replayed it.
        Err(CallError::Rejected { .. }) => {
            forget_now(store, &launch.id)?;
            Ok(None)
        }
        Err(error) => Err(error.into()),
    }
}

fn note(store: &mut Store, id: &str, message: &str) -> Result<()> {
    let tx = store.write()?;
    tx.execute(
        "UPDATE run_launch SET note = ?2 WHERE id = ?1",
        params![id, message],
    )?;
    tx.commit()?;
    Ok(())
}

fn give_up(store: &mut Store, id: &str, reason: &str) -> Result<()> {
    log::warn!("launch {id}: leaving its pane: {reason}");
    let tx = store.write()?;
    tx.execute(
        "UPDATE run_launch SET state = 'unknown', note = ?2 WHERE id = ?1",
        params![id, reason],
    )?;
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests;
