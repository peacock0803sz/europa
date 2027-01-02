# europa

## Installation

The crates are not published on crates.io, so install from a clone of this
repository:

```sh
cargo install --path crates/europa-tui
```

or straight from Git:

```sh
cargo install --git https://github.com/peacock0803sz/europa europa-tui
```

Building needs a C compiler (gcc or clang), because the syntax highlighting
links the C code of tree-sitter and its Python grammar statically into the
binary. The devShell of `nix develop` includes one. Viewing a notebook needs
nothing besides the binary; running its cells needs a Python with `ipykernel`.

## Usage

Open a notebook with:

```sh
europa notebook.ipynb
```

The first screen shows the cells from the top. `q` quits, and `Ctrl-C` does not.
The exit codes are 0 for success and `--help`, 64 for usage errors, 65 for
a notebook that cannot be parsed, 66 for a file that cannot be read, 74 for
a terminal that cannot be used, 101 for a panic, 129 for SIGHUP, 130 for
SIGINT and 143 for SIGTERM.

One cell is selected. Its border line is in reversed colors and starts with
`>>`, and stays on the first line of the screen while the cell scrolls under
it. The status line shows the file name, `unsaved` while results have not been
saved, the state of the kernel and where its Python came from, the number of the
selected cell and the range of cells on screen.

| Keys | Action |
|------|--------|
| `j`, `↓` | One line down |
| `k`, `↑` | One line up |
| `]` | Select the next cell |
| `[` | Go back to the border of the selected cell, or select the previous cell |
| `gg` | Select the first cell |
| `G` | Select the last cell and move to the bottom |
| `r` | Run the selected cell |
| `R` | Run every cell with code, from the top |
| `s`, `Ctrl-S` | Save the results |
| `q` | Quit, asking first when results are unsaved, or close a message |
| `Esc` | Close a message |
| `Ctrl-C`, `ii` | Stop the running cell, or a kernel that is starting |
| `00` | Restart the kernel |

When `j` or `k` scrolls the selected cell off the screen, the nearest cell on
screen becomes the selected one.

### Running cells

The first `r` or `R` looks for a Python and starts a kernel with it, and later
runs go to the same kernel. Cells run one at a time, in the order they were
asked for, and their output appears as it arrives. The border of a cell says
`queued`, `running`, `done` or `failed`. When a cell fails, the cells still
queued are not run. Only Python notebooks run.

`Ctrl-C` or `ii` interrupts the running cell alone. The variables of the
kernel and the output of the cell stay, and the cells still queued are not
run. A cell that catches `KeyboardInterrupt` can go on running, and one that
waits in a top-level `await` goes on until that ends, because of a bug of
`ipykernel` (ipython/ipykernel#881). After 5 seconds a notice says so and points
to `00`.

`00` restarts the kernel, or starts one when none runs. Its variables are gone,
while the outputs and the `done` and `failed` marks stay. The cells still queued
are not run, and only the cell that was running loses its execution count. A
kernel that dies leaves the cells the same way. Runs asked for during a restart
follow it. While a Python is looked for, or a kernel starts or restarts,
`Ctrl-C` or `ii` gives that up. No kernel is left then, not even the one that
was to be restarted, and the next run starts a new one.

The status line says `not responding` while the process of the kernel runs but
does not answer, as when it was suspended. A cell that computes for long does
not cause it. Wait for it, or press `00`.

Cells run in the directory of the notebook, so relative paths and the modules
beside it work. Relative entries of `PYTHONPATH` are read from there too.
`!pip` runs whichever `pip` is on `PATH`, which may not belong to the
environment of the kernel, such as a `.venv`. Use `%pip` instead.

A message that does not fit on one line, such as a failed search, takes the
place of the cells. `j` and `k` scroll it, and `q` or `Esc` closes it.
`Ctrl-C` does not. Quitting during a run interrupts the cell and gives the
kernel 5 seconds to exit before it is killed.

At startup the terminal is asked for its background color in the same
single query as the graphics protocol. When it answers, light or dark
colors are chosen for stderr, errors and code blocks. Without an answer
the background is dark. Terminals that answer in two digits read as dark,
because the query scales 16-bit values down without knowing their digits.

### Saving

`s` or `Ctrl-S` writes the notebook to its file, and nothing else does. Until
then the results are only in memory, and the status line says `unsaved`.

`q` asks first when something is unsaved: `s` saves and quits, `d` quits without
saving, and `Esc` goes back to the cells. During a save, `q` waits for its end
and then quits, or asks when more output came meanwhile. Pressing `q` once more
asks at once, which is the way out when a disk does not answer. Signals and a
panic end Europa without asking, and the unsaved results are lost.

A save changes the outputs and the execution counts of the cells that ran, and
nothing else. The exception is the first save of a file that Jupyter did not
write, which formats all of it as Jupyter does. Saving during a run writes what
has arrived by then, and what comes later is `unsaved` again.

When another program changed the file since Europa last read or wrote it, a
save asks first. `o` overwrites it, which loses the other change, `l` reloads
it, and `Esc` leaves both as they are. A file that was only touched, and holds
the same, is no reason to ask. When the file is gone, `o` writes it again.

Reloading is the way to run a source that was edited elsewhere: press `s`, which
asks even when nothing is unsaved, and then `l`. The file takes the place of
everything on screen, so results that it does not hold are lost, even ones that
were saved before the other program wrote it. The kernel and its variables stay.
Reloading is refused while cells run, so wait for them or press `Ctrl-C`.
Nothing watches the file, and without a change by another program there is
nothing to reload.

A save that fails leaves the old file whole and says why. The new one is
written beside it, to a file whose name starts with `.europa-`, and then
renamed over it, so Europa has to be allowed to write in that directory.
SIGKILL and a power cut can leave that file behind, and so can quitting while a
disk does not answer or is very slow. Symbolic links and permissions stay as
they are. Owners stay where the system allows it, while extended attributes,
ACLs and hard links are not kept.

## Python discovery

The first run looks for a Python that has `ipykernel` and starts the kernel
with it, and the status line names where it came from, such as `idle (.venv)`.
The search is `discover_python` of `europa-kernel`, which picks the first of
these that can import `ipykernel`; `LocalKernel` runs whichever interpreter it
is given.

1. The `kernel.python` setting, an absolute path. When it is set, nothing else
   is tried.
2. `.venv` and then `venv` in the notebook's directory, then in each parent up
   to the root of its Git repository. Both names are tried in one directory
   before its parent, so `nb/venv` comes before `.venv` beside `nb`. Outside a
   repository only the notebook's directory counts.
3. The environment in `$VIRTUAL_ENV`
4. The environment in `$CONDA_PREFIX`
5. `python3` on `PATH`
6. `python` on `PATH`

A `.venv` or `venv` is skipped without being run when another user owns it,
or when its permission bits let anyone else write to it. Only that directory
itself is judged, after following a link; ACLs and the files inside are not
checked. Write access for your own private group is accepted: your primary
group, when it is named after you and lists no other member. The other
candidates are yours to choose and are not checked this way.

Candidates are tried in that order until one works, and a path that already
ran is not run again. Each start has 10 seconds, start-up included, to import
`ipykernel`, with the current directory left off its import path. It runs in
the root directory, so a version manager's shim on `PATH`, such as pyenv's,
picks the version set for `/` rather than the one for the notebook's
directory. Empty and relative `PATH` entries are ignored. When no candidate
works, the error lists every one with the reason and what to do next. When a
`.venv` or `venv` without `ipykernel` is passed over, a notice names the
Python used instead. Europa never installs packages or creates virtual
environments.

The `kernel.python` setting is read from `$XDG_CONFIG_HOME/europa/config.toml`,
or from `~/.config/europa/config.toml` without `XDG_CONFIG_HOME`:

```toml
[kernel]
python = "/home/me/proj/.venv/bin/python"
```

The file is read again for every search, so a mistake in it can be fixed while
Europa runs. Once a search has found a Python, that one is used until Europa
ends, and a later change to the file only counts the next time Europa starts.
A file that cannot be used stops the search and says why. `~` and variables in
the path are not expanded.

## Images

PNG and JPEG outputs are shown inline, in the place where they were produced.
The terminal is asked which graphics protocol it supports (Kitty, Sixel or
iTerm2), and the answer is used when there is one. Terminals that do not
support any, or that do not answer, get half-block characters, which work
everywhere and need no query. The probe can skip the query by choosing
half-blocks by hand, as does a session whose input or output is not a terminal.
In `europa` the same images are scrolled with `j` and `k`.

An image that cannot be read, or that is over 64 million pixels, is named in a
line of its own with the reason, for example `[image/png: broken]`, and the
outputs around it are drawn as usual. If a protocol fails while drawing, the
image is drawn with half-blocks instead.

Inside tmux, `allow-passthrough` is turned on for the pane when the picker is
created, because Kitty, Sixel and iTerm2 images reach the terminal through it.
This also happens when the tests run inside tmux.

A terminal that counts characters of ambiguous width as two columns can shift
the columns of an image drawn with half-blocks, because the half-block
characters are of ambiguous width.

To look at each protocol on a real terminal, build the probe and open the
sample notebook it writes:

```sh
cargo build --release -p europa-tui --example image_probe
target/release/examples/image_probe --write-sample sample.ipynb
target/release/examples/image_probe sample.ipynb --protocol halfblock
```

`j` and `k` scroll and `q` quits. Without `--protocol` the terminal decides.

## Development

The kernel integration tests need a Python with `ipykernel` and never run
inside plain `cargo test`. Point `EUROPA_KERNEL_PYTHON` at such an
interpreter and run the ignored tests serially:

```sh
EUROPA_KERNEL_PYTHON=/path/to/python cargo test -p europa-kernel --test local_kernel -- --ignored --test-threads=1
```

Python discovery has integration tests of the same kind:

```sh
EUROPA_KERNEL_PYTHON=/path/to/python cargo test -p europa-kernel --test discover_python -- --ignored --test-threads=1
```

Its end-to-end tests with fake interpreters need no Python. Plain `cargo test`
runs them, and so does:

```sh
cargo test -p europa-kernel --test discover_wiring --test discover_kill
```

The terminal UI has tests of the same kind, which run, interrupt and restart
cells with a real kernel, and end Europa by `q`, a signal and a panic while the
kernel is idle, busy, restarting or not responding:

```sh
EUROPA_KERNEL_PYTHON=/path/to/python cargo test -p europa-tui --lib -- --ignored real_kernel --test-threads=1
```

Two more need no Python. The first kills a hundred saves and checks that the
notebook is whole after each, and the second measures how long saving 100,000
lines of output takes, and how long keys wait meanwhile:

```sh
cargo test --release -p europa-tui --lib -- --ignored save_survives_a_kill --nocapture
cargo test --release -p europa-tui --lib -- --ignored bench_save --nocapture
```

Europa never installs packages into your Python environment; bring your
own `ipykernel`.

Europa stops kernels on every exit path it controls. A normal shutdown asks
the kernel to exit and kills its process group only after the grace period,
dropping the kernel value kills the group at once, or right after the
spawn returns when a restart is still spawning it, and whenever a kernel
ends, whatever is left of its group is killed too. `kill_all_kernels` is the
best-effort cleanup, which `europa` calls from its panic hook and from the
thread that receives SIGHUP, SIGINT and SIGTERM; it also kills the interpreter
that Python discovery is trying. Nothing starts in that process afterwards,
neither a further interpreter nor a new kernel, so a restart in progress
leaves none behind. From a raw signal handler, set a flag that a normal thread
acts on.
If Europa itself is killed with `SIGKILL`, the kernel still
ends through the Linux parent-death signal and, on both Linux and macOS, the
`JPY_PARENT_PID` watch in `ipykernel`, which checks about once a second.
Processes the kernel started and its connection file are left behind in that
case. An interpreter that discovery is trying ends through the same Linux
signal; on macOS it runs until it exits by itself, since its 10-second limit
ends with Europa.
