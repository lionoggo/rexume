//! `rexume config`: what is ignored, the programs recorded now, and the switch. The recorded
//! command lines are never printed: a line can hold a secret, and a terminal keeps what it shows.

use std::io::{BufRead, Write};
use std::path::Path;

use anyhow::{Context, Result};
use rusqlite::Connection;
use serde_json::{Value, json};

use super::config;
use crate::store::Store;

struct Recorded {
    pane: String,
    name: String,
    cwd: Option<String>,
}

fn recorded(conn: &Connection) -> Result<Vec<Recorded>> {
    Ok(conn
        .prepare("SELECT block_lineage, name, cwd FROM command ORDER BY name, block_lineage")?
        .query_map([], |row| {
            Ok(Recorded {
                pane: row.get(0)?,
                name: row.get(1)?,
                cwd: row.get(2)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
}

fn describe(conn: &Connection) -> Result<Value> {
    let commands: Vec<Value> = recorded(conn)?
        .into_iter()
        .map(|r| json!({ "pane": r.pane, "name": r.name, "cwd": r.cwd }))
        .collect();
    Ok(json!({
        "enabled": config::enabled(conn)?,
        "ignored": config::ignored(conn)?,
        "commands": commands,
    }))
}

/// The state as it is, read without changing the database.
pub(crate) fn show(dir: &Path) -> Result<Value> {
    describe(&Store::open_read_only(dir)?)
}

fn change(dir: &Path, apply: impl FnOnce(&rusqlite::Transaction) -> Result<()>) -> Result<Value> {
    let mut store = Store::open(dir)?;
    let tx = store.write()?;
    apply(&tx)?;
    tx.commit()?;
    describe(store.conn())
}

pub(crate) fn ignore(dir: &Path, name: &str) -> Result<Value> {
    change(dir, |tx| config::ignore(tx, name))
}

pub(crate) fn unignore(dir: &Path, name: &str) -> Result<Value> {
    change(dir, |tx| config::unignore(tx, name).map(|_| ()))
}

pub(crate) fn set_enabled(dir: &Path, on: bool) -> Result<Value> {
    change(dir, |tx| config::set_enabled(tx, on))
}

const HELP: &str = "\
After a restart, each recorded program comes back in its pane as a typed, unrun command line.
  NUMBER    ignore that program, so it never comes back
  i NAME    ignore a program by name, such as `i ssh`
  u NAME    stop ignoring a program
  q         quit (so does an empty line)";

fn screen(conn: &Connection, out: &mut impl Write) -> Result<Vec<String>> {
    let programs = recorded(conn)?;
    let on = if config::enabled(conn)? { "on" } else { "off" };
    writeln!(
        out,
        "\nCommand restore is {on}. Programs recorded in panes now (arguments are not shown):"
    )?;
    if programs.is_empty() {
        writeln!(out, "  none")?;
    }
    for (index, program) in programs.iter().enumerate() {
        let cwd = program.cwd.as_deref().unwrap_or("-");
        writeln!(out, "  {:>2}  {}  {cwd}", index + 1, program.name)?;
    }
    let ignored = config::ignored(conn)?;
    let shown = if ignored.is_empty() {
        "none".to_owned()
    } else {
        ignored.join(", ")
    };
    writeln!(out, "Ignored: {shown}\n{HELP}")?;
    Ok(programs.into_iter().map(|p| p.name).collect())
}

/// Reads one command a line: the interactive form of `ignore` and `unignore`, over plain input and
/// output. It ends at `q` or the end of the input.
pub(crate) fn interactive(dir: &Path, input: impl BufRead, mut out: impl Write) -> Result<()> {
    let mut store = Store::open(dir)?;
    let mut lines = input.lines();
    loop {
        let names = screen(store.conn(), &mut out)?;
        write!(out, "> ")?;
        out.flush()?;
        let Some(line) = lines.next() else {
            writeln!(out)?;
            return Ok(());
        };
        let line = line.context("failed to read the input")?;
        let line = line.trim();
        let (word, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
        let rest = rest.trim();
        let tx = store.write()?;
        let done = match (word, rest) {
            ("" | "q" | "quit", _) => {
                tx.rollback()?;
                return Ok(());
            }
            ("i", name) if !name.is_empty() => config::ignore(&tx, name),
            ("u", name) if !name.is_empty() => config::unignore(&tx, name).map(|_| ()),
            (number, "") => match number.parse::<usize>() {
                Ok(n) if (1..=names.len()).contains(&n) => config::ignore(&tx, &names[n - 1]),
                _ => Err(anyhow::anyhow!("`{number}` names no program")),
            },
            _ => Err(anyhow::anyhow!("`{line}` is not a command")),
        };
        match done {
            Ok(()) => tx.commit()?,
            Err(e) => {
                tx.rollback()?;
                writeln!(out, "{e:#}")?;
            }
        }
    }
}

#[cfg(test)]
mod tests;
