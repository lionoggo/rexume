use std::sync::LazyLock;

use anyhow::{Context, Result};
use rusqlite::params;
use serde_json::{Value, json};

use crate::rex::{CallError, Rex, items, require_str, str_at};
use crate::store::{Store, live_of};

struct Due {
    id: String,
    worker: String,
    label: String,
    state: String,
    session: Option<String>,
    placeholder: Option<String>,
}

/// The predicate of the partial index `task_run_display`, which every daemon pass reads through.
const SHOWING: &str = "r.display_state IN ('needed', 'creating', 'placing')";

pub(super) static DUE: LazyLock<String> = LazyLock::new(|| {
    format!(
        "SELECT r.task_id, t.worker_lineage, r.window_label, r.display_state,
           r.display_placeholder, r.display_session
         FROM task_run r JOIN task t ON t.id = r.task_id
         WHERE {SHOWING}"
    )
});

/// A display that fails, or whose Rex call has an unknown outcome, stays due and is reconciled on a
/// later pass; it must not end the pass, whose cleanup and file interest come after it. Returns
/// whether a display is still due, for which the caller sets a deadline: the daemon's own commits
/// wake nothing, so without one a display left due waits for an unrelated event.
pub fn show_due(rex: &mut Rex, store: &mut Store, instance: &str) -> Result<bool> {
    for display in due(store)? {
        if let Err(e) = show(rex, store, instance, &display) {
            log::warn!("task {}: failed to show its worker pane: {e:#}", display.id);
        }
    }
    Ok(!due(store)?.is_empty())
}

fn due(store: &Store) -> Result<Vec<Due>> {
    Ok(store
        .conn()
        .prepare_cached(&DUE)?
        .query_map([], |row| {
            Ok(Due {
                id: row.get(0)?,
                worker: row.get(1)?,
                label: row.get(2)?,
                state: row.get(3)?,
                placeholder: row.get(4)?,
                session: row.get(5)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
}

fn show(rex: &mut Rex, store: &mut Store, instance: &str, due: &Due) -> Result<()> {
    let Some(worker) = live_of(store.conn(), instance, &due.worker)? else {
        return give_up(rex, store, due, "the worker pane is not on the server");
    };
    // A closed worker keeps its `live` row, so this is how one closed since it failed shows.
    let Some(session) = rex.block_session(&worker)? else {
        return give_up(rex, store, due, "the worker pane has no session");
    };
    let listed = rex.call("session.list_blocks", &json!({ "session_id": session }))?;
    let placement = items(&listed, "/blocks")
        .iter()
        .find(|block| str_at(block, "/block_id") == Some(&worker))
        .and_then(|block| str_at(block, "/placement"));
    if placement == Some("placed") {
        return close_placeholder(rex, store, due, &session);
    }

    let placeholder_label = placeholder_label(&due.id);
    // The recorded placeholder is found by its ID, which a relabel does not change; the label finds
    // one whose creation reply was lost.
    let found = items(&listed, "/blocks").iter().find(|block| {
        let recorded =
            due.placeholder.is_some() && str_at(block, "/block_id") == due.placeholder.as_deref();
        str_at(block, "/placement") == Some("placed")
            && (recorded || str_at(block, "/label") == Some(&placeholder_label))
    });
    let (window, placeholder) = if let Some(found) = found {
        (
            str_at(found, "/window_id")
                .context("the display placeholder has no window")?
                .to_owned(),
            require_str(found, "/block_id")?,
        )
    } else if due.state == "placing" {
        return finish(
            store,
            &due.id,
            "failed",
            Some("the display placeholder disappeared before the worker was placed"),
        );
    } else {
        create_placeholder(rex, store, due, &session, &placeholder_label)?
    };
    remember_placeholder(store, &due.id, &window, &placeholder)?;
    match rex.call(
        "session.move_block",
        &json!({
            "session_id": session,
            "block_id": worker,
            "anchor_block_id": placeholder
        }),
    ) {
        Ok(_) => close_placeholder_ids(rex, store, &due.id, &session, &placeholder),
        Err(CallError::Unknown(error)) => note(store, &due.id, &error),
        // A refused move changed nothing, so the placeholder is alone in its window.
        Err(error) => {
            let reason = error.to_string();
            discard_then_fail(rex, store, &due.id, &session, &placeholder, &reason)
        }
    }
}

/// Fails a display whose worker is gone, after closing its placeholder: the recorded one, or one
/// whose creation reply was lost, which the session it was created in lists by its label.
fn give_up(rex: &mut Rex, store: &mut Store, due: &Due, reason: &str) -> Result<()> {
    if let Some(placeholder) = due.placeholder.as_deref()
        && let Some(session) = rex.block_session(placeholder)?
    {
        return discard_then_fail(rex, store, &due.id, &session, placeholder, reason);
    }
    if due.state == "creating"
        && let Some(session) = due.session.as_deref()
    {
        let listed = match rex.call("session.list_blocks", &json!({ "session_id": session })) {
            Ok(listed) => Some(listed),
            Err(error) if error.not_found() => None,
            Err(error) => return Err(error.into()),
        };
        let label = placeholder_label(&due.id);
        let found = listed.as_ref().and_then(|listed| {
            items(listed, "/blocks")
                .iter()
                .find(|block| str_at(block, "/label") == Some(&label))
                .and_then(|block| str_at(block, "/block_id"))
                .map(str::to_owned)
        });
        if let Some(placeholder) = found {
            return discard_then_fail(rex, store, &due.id, session, &placeholder, reason);
        }
    }
    finish(store, &due.id, "failed", Some(reason))
}

fn placeholder_label(id: &str) -> String {
    format!("rexume display {id}")
}

/// Closes a placeholder the worker never joined, so that a failed display leaves no empty tab, and
/// only then fails the display. A close without an answer leaves the display due with the
/// placeholder recorded, so a later pass finds the placeholder gone or still there and closes it;
/// failing it now would leave an open placeholder that nothing reads again.
fn discard_then_fail(
    rex: &mut Rex,
    store: &mut Store,
    id: &str,
    session: &str,
    placeholder: &str,
    reason: &str,
) -> Result<()> {
    match rex.call(
        "block.close",
        &json!({ "session_id": session, "block_id": placeholder }),
    ) {
        Ok(_) => finish(store, id, "failed", Some(reason)),
        Err(error) if error.not_found() => finish(store, id, "failed", Some(reason)),
        Err(error @ (CallError::Unknown(_) | CallError::Unsent(_))) => note(
            store,
            id,
            &format!("{reason}; closing its placeholder {placeholder}: {error}"),
        ),
        Err(error) => finish(
            store,
            id,
            "failed",
            Some(&format!(
                "{reason}; its placeholder {placeholder} did not close: {error}"
            )),
        ),
    }
}

fn create_placeholder(
    rex: &mut Rex,
    store: &mut Store,
    due: &Due,
    session: &str,
    placeholder_label: &str,
) -> Result<(String, String)> {
    // A creation whose reply was lost is made again with the same key only on a server that honors
    // it; an older one would create a second window.
    if due.state == "creating" {
        let status = rex.call("server.status", &json!({}))?;
        let revision = status.pointer("/api_revision").and_then(Value::as_i64);
        if revision.is_none_or(|r| r < super::run::launch::IDEMPOTENCY_REVISION) {
            let reason = "whether Rex created the display window is unknown, and this Rex server \
                          cannot retry it safely";
            finish(store, &due.id, "failed", Some(reason))?;
            anyhow::bail!("{reason}");
        }
    }
    let tx = store.write()?;
    tx.execute(
        "UPDATE task_run SET display_state = 'creating', display_session = ?2, display_note = NULL
         WHERE task_id = ?1",
        params![due.id, session],
    )?;
    tx.commit()?;
    let created = match rex.call(
        "session.new_window",
        &json!({
            "session_id": session,
            "window_label": due.label,
            "focus": false,
            "idempotency_key": format!("rexume-task-display-{}", due.id),
            "layout": { "block": {
                "flavor": "com.superlogical.terminal.shell",
                "label": placeholder_label
            }}
        }),
    ) {
        Ok(created) => created,
        Err(CallError::Unknown(error)) => {
            note(store, &due.id, &error)?;
            return Err(CallError::Unknown(error).into());
        }
        Err(error) => {
            finish(store, &due.id, "failed", Some(&error.to_string()))?;
            return Err(error.into());
        }
    };
    let window = require_str(&created, "/window_id")?;
    let placeholder = created
        .pointer("/block_ids/0")
        .and_then(Value::as_str)
        .context("the display window has no placeholder pane")?
        .to_owned();
    Ok((window, placeholder))
}

fn close_placeholder(rex: &mut Rex, store: &mut Store, due: &Due, session: &str) -> Result<()> {
    match due.placeholder.as_deref() {
        Some(placeholder) => close_placeholder_ids(rex, store, &due.id, session, placeholder),
        None => finish(store, &due.id, "shown", None),
    }
}

fn close_placeholder_ids(
    rex: &mut Rex,
    store: &mut Store,
    id: &str,
    session: &str,
    placeholder: &str,
) -> Result<()> {
    match rex.call(
        "block.close",
        &json!({ "session_id": session, "block_id": placeholder }),
    ) {
        Ok(_) => finish(store, id, "shown", None),
        Err(error) if error.not_found() => finish(store, id, "shown", None),
        Err(CallError::Unknown(error)) => note(store, id, &error),
        Err(error) => finish(store, id, "failed", Some(&error.to_string())),
    }
}

fn remember_placeholder(store: &mut Store, id: &str, window: &str, pane: &str) -> Result<()> {
    let tx = store.write()?;
    tx.execute(
        "UPDATE task_run SET display_state = 'placing', display_window_id = ?2,
           display_placeholder = ?3, display_note = NULL WHERE task_id = ?1",
        params![id, window, pane],
    )?;
    tx.commit()?;
    Ok(())
}

fn note(store: &mut Store, id: &str, message: &str) -> Result<()> {
    let tx = store.write()?;
    tx.execute(
        "UPDATE task_run SET display_note = ?2 WHERE task_id = ?1",
        params![id, message],
    )?;
    tx.commit()?;
    Ok(())
}

fn finish(store: &mut Store, id: &str, state: &str, note: Option<&str>) -> Result<()> {
    let tx = store.write()?;
    tx.execute(
        "UPDATE task_run SET display_state = ?2, display_note = ?3 WHERE task_id = ?1",
        params![id, state, note],
    )?;
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests;
