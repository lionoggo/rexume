use std::fs::File;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use super::caller::caller;
use super::evidence::RESULT_LIMIT;
use super::register::register;
use super::{NewTask, Returned, wait};
use crate::rex::{CallError, Rex, str_at};
use crate::store::{Store, create_private_dir, new_id};
use launch::IDEMPOTENCY_REVISION;

const WINDOW_LABEL_LIMIT: usize = 128;
const HOLD: &str = "read -r _; out=$1; shift; \"$@\" </dev/null >\"$out\" 2>&1; status=$?; \
                    [ -s \"$out\" ] || printf 'exit %s\\n' \"$status\" >\"$out\"; exit \"$status\"";

pub struct RunOne<'a> {
    pub title: &'a str,
    pub window_label: &'a str,
    pub visible: bool,
    pub cwd: &'a Path,
    pub result_file: Option<&'a Path>,
    pub keep_pane: bool,
    pub keep_on_failure: bool,
    pub timeout: Duration,
    pub argv: &'a [String],
    pub meta: &'a str,
}

pub struct Outcome {
    pub value: Value,
    pub returned: Returned,
    pub state: String,
}

pub fn run_once(state_dir: &Path, options: RunOne<'_>) -> Result<Outcome> {
    if options.argv.is_empty() {
        bail!("the command is empty");
    }
    label("window", options.window_label)?;
    label("pane", options.title)?;
    if !options.cwd.is_dir() {
        bail!("`{}` is not a directory", options.cwd.display());
    }
    let result_file = result_file(state_dir, options.result_file)?;
    let mut store = Store::open(state_dir)?;
    let mut owner = caller(&store)?;
    let session = owner
        .rex
        .block_session(&owner.block)?
        .with_context(|| format!("pane {} is not on the server", owner.block))?;
    let Created {
        launch,
        worker,
        window,
    } = create_pane(
        &mut store,
        &mut owner.rex,
        &owner.instance,
        &session,
        &result_file,
        &options,
    )?;

    let id = match register(
        state_dir,
        &NewTask {
            worker: &worker,
            title: options.title,
            result_file: Some(&result_file),
            keep_pane: options.keep_pane,
            keep_on_failure: Some(options.keep_on_failure),
            run_placement: Some(if options.visible {
                "visible"
            } else {
                "detached"
            }),
            window_label: Some(options.window_label),
            launch: Some(&launch),
            meta: options.meta,
        },
    ) {
        Ok((_, _, id)) => id,
        Err(error) => {
            if close_created(&mut owner.rex, &session, &worker, window.as_deref()) {
                launch::forget_now(&mut store, &launch)?;
            }
            return Err(error).context("failed to register the command");
        }
    };
    start(&mut owner.rex, &session, &worker, window.as_deref(), &id)?;

    // The daemon releases a finished run in the commit that finishes it, so the task `wait`
    // returns already shows it released.
    let (task, returned) = wait(state_dir, &id, options.timeout)?;
    let state = str_at(&task, "/state").unwrap_or("unknown").to_owned();
    let output = read_output(&result_file);
    let value = json!({
        "version": 1,
        "task": task,
        "placement": if options.visible { "visible" } else { "detached" },
        "window_label": options.window_label,
        "window_id": window,
        "pane_id": worker,
        "result_file": result_file,
        "output": output,
    });
    Ok(Outcome {
        value,
        returned,
        state,
    })
}

/// Writes the line the pane's program waits for. A write without an answer may still start the
/// command, so it is neither repeated, which would type into the command, nor followed by a close,
/// which could end it: the run's exit, which the daemon records, settles it, so the caller waits as
/// usual.
fn start(rex: &mut Rex, session: &str, worker: &str, window: Option<&str>, id: &str) -> Result<()> {
    match rex.block_method_with(session, worker, "write", &json!({ "data": "\n" })) {
        Ok(_) => Ok(()),
        Err(CallError::Unknown(error)) => {
            log::warn!(
                "task {id}: whether its command in pane {worker} started is unknown ({error}); \
                 waiting for its exit"
            );
            Ok(())
        }
        // Nothing reached the pane, which still waits for its line.
        Err(error) => {
            let _ = close_created(rex, session, worker, window);
            Err(error)
                .with_context(|| format!("task {id} was registered, but its command did not start"))
        }
    }
}

struct Created {
    launch: String,
    worker: String,
    window: Option<String>,
}

/// Creates the pane after committing a launch for it, so that the daemon closes a pane this client
/// leaves unregistered.
fn create_pane(
    store: &mut Store,
    rex: &mut Rex,
    instance: &str,
    session: &str,
    result_file: &Path,
    options: &RunOne<'_>,
) -> Result<Created> {
    let options_json = json!({
        "cwd": options.cwd,
        "command": hold_command(result_file, options.argv),
        "exit": { "on_completion": false }
    });
    let (launch, key) = launch::new_launch();
    let (method, params) = if options.visible {
        (
            "session.new_window",
            json!({
                "session_id": session,
                "window_label": options.window_label,
                "focus": false,
                "idempotency_key": key,
                "layout": { "block": {
                    "flavor": "com.superlogical.terminal.shell",
                    "label": options.title,
                    "options": options_json
                }}
            }),
        )
    } else {
        (
            "session.new_block",
            json!({
                "session_id": session,
                "flavor": "com.superlogical.terminal.shell",
                "label": options.title,
                "idempotency_key": key,
                "options": options_json
            }),
        )
    };
    launch::begin(store, &launch, instance, session, method, &params)?;
    let reply = match create(rex, instance, method, &params) {
        Ok(reply) => reply,
        Err(Creation::Refused(error)) => {
            launch::forget_now(store, &launch)?;
            return Err(error);
        }
        // The launch stays, so the daemon learns the pane, if any, and closes it once this exits.
        Err(Creation::Unknown(error)) => return Err(error),
    };
    let (worker, window) = launch::created_ids(method, &reply)?;
    launch::created(store, &launch, &worker, window.as_deref())?;
    Ok(Created {
        launch,
        worker,
        window,
    })
}

#[derive(Debug)]
enum Creation {
    /// Rex created nothing.
    Refused(anyhow::Error),
    /// A pane may exist.
    Unknown(anyhow::Error),
}

impl std::fmt::Display for Creation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (Self::Refused(error) | Self::Unknown(error)) = self;
        write!(f, "{error:#}")
    }
}

impl std::error::Error for Creation {}

/// Makes a creation whose reply is lost once more with the same key, which Rex answers with the
/// first call's reply, after waiting for it if it still runs, instead of creating again. Rex keeps
/// keys in memory only, so the retry needs the server instance the first call went to, and a
/// server that takes keys at all; otherwise the pane may exist and is left to the daemon.
fn create(rex: &mut Rex, instance: &str, method: &str, params: &Value) -> Result<Value, Creation> {
    let first = match rex.call(method, params) {
        Err(CallError::Unknown(first)) => first,
        Ok(reply) => return Ok(reply),
        Err(error) => return Err(Creation::Refused(error.into())),
    };
    let unknown = |why: String| {
        Creation::Unknown(anyhow::anyhow!(
            "whether Rex created the pane is unknown ({first}): {why}; the daemon closes a pane \
             it created once this command exits"
        ))
    };
    let status = rex
        .call("server.status", &json!({}))
        .map_err(|e| unknown(e.to_string()))?;
    if str_at(&status, "/instance_id") != Some(instance) {
        return Err(unknown("the Rex server restarted".into()));
    }
    let revision = status.pointer("/api_revision").and_then(Value::as_i64);
    if revision.is_none_or(|r| r < IDEMPOTENCY_REVISION) {
        return Err(unknown("this Rex server cannot retry it safely".into()));
    }
    // A refused retry shows the first call created nothing, since Rex would have replayed its reply.
    match rex.call(method, params) {
        Ok(reply) => Ok(reply),
        Err(CallError::Unknown(retry)) => Err(unknown(retry)),
        Err(error) => Err(Creation::Refused(error.into())),
    }
}

fn hold_command(result_file: &Path, command: &[String]) -> Vec<String> {
    let mut argv = vec![
        "/bin/sh".to_owned(),
        "-c".to_owned(),
        HOLD.to_owned(),
        "sh".to_owned(),
        result_file.to_string_lossy().into_owned(),
    ];
    argv.extend(command.iter().cloned());
    argv
}

fn result_file(state_dir: &Path, given: Option<&Path>) -> Result<PathBuf> {
    if let Some(path) = given {
        let parent = path
            .parent()
            .with_context(|| format!("`{}` has no directory", path.display()))?;
        if !parent.is_dir() {
            bail!("`{}` is not a directory", parent.display());
        }
        return Ok(path.to_owned());
    }
    let dir = state_dir.join("runs");
    create_private_dir(&dir)?;
    Ok(dir.join(format!("{}.txt", new_id())))
}

fn label(kind: &str, value: &str) -> Result<()> {
    if value.is_empty() {
        bail!("the {kind} label is empty");
    }
    if value.chars().count() > WINDOW_LABEL_LIMIT {
        bail!("the {kind} label is longer than {WINDOW_LABEL_LIMIT} characters");
    }
    Ok(())
}

fn read_output(path: &Path) -> Option<String> {
    let mut bytes = Vec::new();
    File::open(path)
        .ok()?
        .take(RESULT_LIMIT + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if u64::try_from(bytes.len()).ok()? > RESULT_LIMIT {
        return None;
    }
    String::from_utf8(bytes).ok()
}

/// Returns whether the pane is known to be gone.
fn close_created(rex: &mut Rex, session: &str, worker: &str, window: Option<&str>) -> bool {
    let (method, params) = window.map_or_else(
        || {
            (
                "block.close",
                json!({ "session_id": session, "block_id": worker }),
            )
        },
        |window| {
            (
                "session.close_window",
                json!({ "session_id": session, "window_id": window }),
            )
        },
    );
    match rex.call(method, &params) {
        Ok(_) => true,
        Err(error) if error.not_found() => true,
        Err(error) => {
            log::warn!("failed to close pane {worker}: {error}");
            false
        }
    }
}

pub(super) mod launch;

#[cfg(test)]
mod tests;
