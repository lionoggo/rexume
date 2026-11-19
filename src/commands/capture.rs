//! What the daemon records of a pane's foreground program, read when Rex reports a change of it.
//! The read of the process comes before the transaction that commits it, since a transaction does
//! no I/O.

use std::path::Path;

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::Value;

use super::{config, line::typeable};
use crate::proc;
use crate::rex::str_at;
use crate::store::lineage_of;

/// A command line longer than this is not recorded: it would not be a line anyone reads before
/// pressing Return.
const LIMIT: usize = 4096;

pub(crate) const RECORDED: &str =
    "SELECT pid FROM command WHERE block_lineage = ?1 AND instance_id = ?2";

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Capture {
    /// No program worth a line is in the foreground.
    Clear,
    /// The recorded process is still the foreground; Rex reports it again when it changes
    /// directory.
    Cwd {
        pid: i64,
        cwd: Option<String>,
    },
    Set(Command),
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Command {
    pub pid: i64,
    pub name: String,
    pub argv: Vec<String>,
    pub cwd: Option<String>,
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn runs_programs(foreground: &Value) -> bool {
    [str_at(foreground, "/argv0"), str_at(foreground, "/name")]
        .into_iter()
        .flatten()
        .any(|name| proc::is_wrapper(file_name(name)))
}

/// A program that rewrites its process title, as `npm` does, leaves the title in `argv[0]`: a
/// line holding it would run something else. A name with a blank is a program only when it is a
/// path that exists.
fn title_rewritten(program: &str) -> bool {
    program.contains(char::is_whitespace) && !Path::new(program).exists()
}

/// An agent's program is the runtime's to reopen, or to leave as a shell: a pane whose recorded
/// occupant is not the foreground process, as when a wrapper reported for the program it started,
/// would otherwise come back as a new, empty conversation.
pub(crate) fn is_agent(name: &str) -> bool {
    use clap::ValueEnum as _;
    crate::runtime::Runtime::value_variants()
        .iter()
        .any(|runtime| runtime.as_str() == name)
}

fn recordable(argv: &[String]) -> bool {
    argv.first().is_some_and(|program| !program.is_empty())
        && argv.iter().all(|word| typeable(word))
        && argv.iter().map(|word| word.len() + 1).sum::<usize>() <= LIMIT
}

/// `block` is the live ID the event names; a pane Rex has not named to the store yet has no
/// recorded program to compare with.
pub(crate) fn read(
    conn: &Connection,
    instance: &str,
    block: &str,
    foreground: Option<&Value>,
) -> Result<Capture> {
    let Some(foreground) = foreground.filter(|f| f.is_object()) else {
        return Ok(Capture::Clear);
    };
    let Some(pid) = foreground.get("pid").and_then(Value::as_i64) else {
        return Ok(Capture::Clear);
    };
    if runs_programs(foreground) || !config::enabled(conn)? {
        return Ok(Capture::Clear);
    }
    let cwd = str_at(foreground, "/cwd").map(str::to_owned);
    let recorded: Option<i64> = match lineage_of(conn, instance, block)? {
        Some(lineage) => conn
            .query_row(RECORDED, params![lineage, instance], |row| row.get(0))
            .optional()?,
        None => None,
    };
    if recorded == Some(pid) {
        return Ok(Capture::Cwd { pid, cwd });
    }
    let Some(launch) = u32::try_from(pid).ok().and_then(proc::launch) else {
        return Ok(Capture::Clear);
    };
    // The environment is read with the arguments and goes no further.
    let argv = launch.argv;
    if !recordable(&argv) || title_rewritten(&argv[0]) {
        return Ok(Capture::Clear);
    }
    let name = file_name(&argv[0]).to_owned();
    if name.is_empty() || is_agent(&name) || config::is_ignored(conn, &name)? {
        return Ok(Capture::Clear);
    }
    Ok(Capture::Set(Command {
        pid,
        name,
        argv,
        cwd,
    }))
}

pub(crate) fn apply(
    tx: &Transaction,
    instance: &str,
    lineage: &str,
    capture: &Capture,
) -> Result<()> {
    match capture {
        Capture::Clear => {
            tx.execute(
                "DELETE FROM command WHERE block_lineage = ?1",
                params![lineage],
            )?;
        }
        Capture::Cwd { pid, cwd } => {
            tx.execute(
                "UPDATE command SET cwd = COALESCE(?1, cwd)
                 WHERE block_lineage = ?2 AND instance_id = ?3 AND pid = ?4",
                params![cwd, lineage, instance, pid],
            )?;
        }
        Capture::Set(command) => {
            tx.execute(
                "INSERT INTO command (block_lineage, instance_id, pid, name, argv, cwd)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT (block_lineage) DO UPDATE SET instance_id = excluded.instance_id,
                   pid = excluded.pid, name = excluded.name, argv = excluded.argv,
                   cwd = excluded.cwd",
                params![
                    lineage,
                    instance,
                    command.pid,
                    command.name,
                    serde_json::to_string(&command.argv)?,
                    command.cwd
                ],
            )?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
