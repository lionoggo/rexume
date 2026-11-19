//! A pane's program as an unsent command line: what is recorded while the program runs, which
//! programs are left out, and the line a restore types into the pane's shell.

pub(crate) mod capture;
pub(crate) mod config;
mod line;
pub(crate) mod manage;

pub(crate) use line::{Shell, line};
