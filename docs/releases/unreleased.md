`rexume task run` runs a one-shot command, such as a build, test, lint, or diagnostic, as a non-interactive task: it creates the pane, registers the command before starting it, waits for the result, and prints the combined output. It starts the command in a detached pane by default, so these commands no longer add transient tabs to the current Rex session. `--window-label` only records the label to use if the pane is shown; `--visible` opts into a tab from the start, and `--keep-pane` implies it. The command's stdin is `/dev/null`, so one that asks for input fails instead of waiting in a pane nobody sees.

A pane `task run` created but did not get to register, because it was killed or failed, is closed by the daemon once `task run` has exited, instead of waiting unseen in a detached pane.

The daemon finishes the lifecycle, not only the short-lived client that starts it. Once the command exits, a successful run is released and its disposable pane closed even when the client was backgrounded or exited early; the round stays unacknowledged, so the owner still gets a finished notice when the client did not return the result. With `--keep-on-failure`, a failed detached command is moved into a labelled tab and left unreleased for inspection. A command that exits 0 completes even when its output is over 1 MiB or not UTF-8; its result then names the output file.

`task run` exits 0 for a completed command, 4 for one that finished without completing, 3 when the worker blocks, and 124 when its timeout passes, always with its JSON on stdout; 1 stays Rexume's own failure.

The schema is version 16.
