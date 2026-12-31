# Watch

See what AI agents are changing in a git project, live. Works with any tool
(Claude Code, OpenCode, Codex, Gemini CLI, an editor...) because it watches the
folder and git, not the tool.

Open it by right-clicking a project folder and choosing **Watch Changes**, or run
`watch.exe <folder>`.

## What it shows

- **Changes**: files that differ, newest first, with a dot on what you haven't looked at.
- **Timeline**: every individual edit since you opened the project, even ones
  later overwritten or reverted. Kept after closing, within a size and age limit.
- **Restore**: put a file back to any point in its timeline. Always asks first, and
  the replaced version stays in the timeline.
- **Reviewed**: tick off files; the tick goes away if a file is edited again.
- **Notes**: select lines, press `C`, and copy all notes as one prompt for your agent.
  Changes can also be copied as a prompt for a second opinion.
- **Warnings**: removed or disabled tests, large deletions, password files, secret keys.
- **Commits** and **Files**: look inside a commit, or read any file.
- **Follow**: jumps to each edit as it lands. Picking a file yourself pauses it.
- **Compare with**: uncommitted changes, a checkpoint you set (survives the agent
  committing), or the branch you forked from.
- Split, unified and full-file views, word-level highlights, find, ignore whitespace.

Keys: `↑ ↓` files, `N P` changes, `1 2 3` views, `F` follow, `R` reviewed, `C` note, `W` whitespace,
`Ctrl+F` find, `Ctrl +/-` code size, `F5` refresh, `Ctrl+O` open, `Ctrl+,` settings, `F1` help and colour legend.

## Build

    cargo build --release        # target/release/watch.exe
    cargo test

`watch.exe --register` and `--unregister` add and remove the Explorer menu entry.
Settings, window positions and saved timelines (`history`, at most 1 GB, never encrypted)
live in `%APPDATA%\Watch`; a crash leaves `crash.log` beside them.

## How it fits together

| File | Role |
| --- | --- |
| `engine.rs` | Watches the folder, runs `git status`, records edits, keeps checkpoints, restores files |
| `history.rs` | Saves timelines to disk and keeps them under the limits |
| `pairs.rs` | Recognises files renamed without `git mv` |
| `risk.rs` | Decides which changes deserve a warning |
| `review.rs`, `notes.rs` | Notes, reviewed marks and prompts; their windows |
| `loader.rs` | Loads and diffs the selected file off the UI thread |
| `git.rs` | Read-only git calls; never takes locks an agent might need |
| `store.rs` | Compressed file versions, in memory with a size cap or from a saved timeline |
| `diff.rs`, `syntax.rs` | Line and word diffs, row layout, syntax colours |
| `view.rs` | The diff canvas, which only draws visible rows |
| `session.rs`, `app.rs`, `widgets.rs`, `theme.rs` | Project state and UI |
| `placement.rs` | Remembers each project's window position and fits it to the screen |
| `windows.rs` | One window per project, and locks shared between windows |
| `agents.rs`, `shell.rs` | Finds running agents; Explorer menu and editors |
