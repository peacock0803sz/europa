//! Command line arguments.

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::ExitCode;

use crate::exit::EX_USAGE;

/// What `--help` tells beyond the arguments.
const HELP: &str = r#"Keys:
  j, k, arrows  Move one line, or scroll a message
  ], [          Select the next or previous cell
  gg, G         Select the first or last cell
  r             Run the selected cell
  R             Run every cell with code, from the top
  s, Ctrl-S     Save the results
  q             Quit, or close a message
  Esc           Close a message
  Ctrl-C, ii    Stop the running cell, or a kernel that is starting
  00            Restart the kernel

Ctrl-C or ii stops only the running cell: the variables and its output stay,
and the cells still waiting are not run. q quits, and Ctrl-C does not.

A restart loses the variables and keeps the outputs. The status line says
not responding while the kernel does not answer. Wait for it, or press 00.

Saving:
  The file is written only when asked to, with s or Ctrl-S. Outputs and
  execution counts are all that changes, but the first save of a file that
  Jupyter did not write formats all of it as Jupyter does.

  The status line says unsaved while results have not been saved.
  Quitting then asks first: s saves and quits, d quits without saving, and
  Esc goes back. Signals end Europa without asking, which loses the results.

  When another program changed the file, Europa asks before it writes:
  o overwrites it, which loses that change, and Esc leaves the file alone.
  l reloads it, which keeps the variables but loses every result that is not
  in the file. It is refused while cells run.

Python:
  The first run looks for a Python with ipykernel, in order: kernel.python,
  .venv or venv from the directory of the notebook up to the root of its Git
  repository, $VIRTUAL_ENV, $CONDA_PREFIX, then python3 and python on PATH.
  When kernel.python is set, nothing else is tried. It is read from
  europa/config.toml in $XDG_CONFIG_HOME, or else in ~/.config:

    [kernel]
    python = "/home/me/proj/.venv/bin/python"

Cells run in the directory of the notebook.

Exit codes:
  0 success, 64 usage error, 65 notebook not understood, 66 file not read,
  74 terminal not usable, 101 panic, 129 SIGHUP, 130 SIGINT, 143 SIGTERM"#;

/// Arguments of the viewer.
#[derive(clap::Parser)]
#[command(
    name = "europa",
    about = "View and run a Jupyter notebook in the terminal",
    after_help = HELP
)]
pub(crate) struct Args {
    /// The notebook to open
    pub(crate) notebook: PathBuf,
}

/// Read the notebook path from `args`.
pub(crate) fn parse(args: impl IntoIterator<Item = OsString>) -> Result<PathBuf, ExitCode> {
    use clap::Parser;
    match Args::try_parse_from(args) {
        Ok(got) => Ok(got.notebook),
        Err(error) if error.kind() == clap::error::ErrorKind::DisplayHelp => {
            print!("{}", error.render());
            Err(ExitCode::SUCCESS)
        }
        Err(error) => {
            eprint!("{}", error.render());
            Err(ExitCode::from(EX_USAGE))
        }
    }
}
