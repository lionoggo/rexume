//! A Rex server for unit tests that answers each call from a function and records the calls.

use std::io::{BufRead as _, BufReader, Write as _};
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex};

use anyhow::Result;
use serde_json::{Value, json};

use crate::rex::{Pipe, Rex};

pub(crate) type Calls = Arc<Mutex<Vec<(String, Value)>>>;
pub(crate) type Answer = fn(&str, &Value) -> Result<Value, String>;

/// A Rex server that answers each call with `answer` and records it.
pub(crate) fn connect(answer: Answer) -> Result<(Rex, Calls)> {
    let (ours, theirs) = UnixStream::pair()?;
    let calls = Calls::default();
    let seen = Arc::clone(&calls);
    std::thread::spawn(move || -> Result<()> {
        let mut out = theirs.try_clone()?;
        for line in BufReader::new(theirs).lines() {
            let request: Value = serde_json::from_str(&line?)?;
            let method = request["method"].as_str().unwrap_or_default().to_owned();
            let reply = match answer(&method, &request["params"]) {
                Ok(result) => json!({ "id": request["id"], "result": result }),
                Err(error) => json!({ "id": request["id"], "error": error }),
            };
            seen.lock()
                .unwrap()
                .push((method, request["params"].clone()));
            writeln!(out, "{reply}")?;
        }
        Ok(())
    });
    Ok((Rex::Pipe(Pipe::new(ours)?), calls))
}

pub(crate) fn methods(calls: &Calls) -> Vec<String> {
    calls
        .lock()
        .unwrap()
        .iter()
        .map(|(m, _)| m.clone())
        .collect()
}
