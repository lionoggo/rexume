use std::io::IsTerminal as _;
use std::path::Path;

use anyhow::{Result, bail};
use clap::Subcommand;
use clap::builder::NonEmptyStringValueParser;
use serde_json::Value;

use crate::commands::manage;

pub(super) const EXAMPLES: &str = "\
Examples:
  rexume config                          # change the settings by answering prompts
  rexume config show                     # what is on, ignored, and recorded now
  rexume config commands ignore ssh      # ssh never comes back as a typed line
  rexume config commands unignore ssh    # it does again
  rexume config commands off             # no program comes back; agents still reopen

Rexume never runs a typed line, and never types one for an agent's own program, a shell, a
program whose arguments hold a newline, tab, or other control character, or into a shell other
than zsh, bash, or fish.";

const COMMANDS_EXAMPLES: &str = "\
Examples:
  rexume config commands ignore ssh
  rexume config commands unignore ssh
  rexume config commands off
  rexume config commands on

A program is named by its executable's file name, as `rexume config show` lists it under
`commands`: `ssh`, not `/usr/bin/ssh`.";

#[derive(Subcommand)]
pub(super) enum Command {
    /// Print every setting and the programs recorded in panes now
    ///
    /// `enabled` is whether command lines are recorded, `ignored` the programs that never come
    /// back, and `commands` each pane's recorded program, by name and directory. Prints JSON, without the command lines, which can hold secrets. Reads the state database
    /// without changing it.
    Show,
    /// Choose which programs come back as a typed, unrun command line
    ///
    /// While a program other than an agent conversation runs in a pane, Rexume records its command
    /// line and directory. After the Rex server restarts, it types `cd DIR && COMMAND` into the
    /// restored pane's shell without pressing Return. These commands turn that on or off and
    /// ignore programs by name.
    #[command(after_help = COMMANDS_EXAMPLES)]
    Commands {
        #[command(subcommand)]
        command: Commands,
    },
}

#[derive(Subcommand)]
pub(super) enum Commands {
    /// Record command lines and type them into restored panes, which is the default
    ///
    /// Prints the settings as `show` does.
    On,
    /// Stop recording command lines, and delete those recorded
    ///
    /// A line already planned for a restore is skipped. Prints the settings as `show` does.
    Off,
    /// Never record or type the command line of a program
    ///
    /// Matches the file name of the program's executable, as `show` lists it, such as `ssh`; a
    /// path or a pattern matches nothing. Deletes the line already recorded for it and skips a
    /// planned line of it. Prints the settings as `show` does.
    Ignore {
        /// The program's file name
        #[arg(value_name = "NAME", value_parser = NonEmptyStringValueParser::new())]
        name: String,
    },
    /// Record and type the command lines of an ignored program again
    ///
    /// Prints the settings as `show` does.
    Unignore {
        /// The program's file name
        #[arg(value_name = "NAME", value_parser = NonEmptyStringValueParser::new())]
        name: String,
    },
}

/// Without a subcommand: the interactive form, which needs a terminal so that a script or an agent
/// never waits for input.
pub(super) fn run(command: Option<Command>, dir: &Path) -> Result<(Value, u8)> {
    let value = match command {
        Some(Command::Show) => manage::show(dir)?,
        Some(Command::Commands { command }) => match command {
            Commands::On => manage::set_enabled(dir, true)?,
            Commands::Off => manage::set_enabled(dir, false)?,
            Commands::Ignore { name } => manage::ignore(dir, &name)?,
            Commands::Unignore { name } => manage::unignore(dir, &name)?,
        },
        None => {
            let input = std::io::stdin();
            if !input.is_terminal() {
                bail!(
                    "`rexume config` with no subcommand asks questions and needs a terminal; \
                     run `rexume config --help` for the commands that do not"
                );
            }
            manage::interactive(dir, input.lock(), std::io::stdout().lock())?;
            return Ok((Value::Null, 0));
        }
    };
    Ok((value, 0))
}
