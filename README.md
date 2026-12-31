# Watch

See what AI agents are changing in a git project, live. Works with any tool
(Claude Code, OpenCode, Codex, Gemini CLI, an editor...) because it watches the
folder and git, not the tool.

Open it by right-clicking a project folder and choosing **Watch Changes**, or run
`watch.exe <folder>`.

## What it shows

- **Changes**: files that differ, newest first, with a dot on what you haven't looked at.
- **Timeline**: every individual edit since you opened the project, even ones
  later overwritten or reverted. Kept in memory only.
- **Commits** and **Files**: look inside a commit, or read any file.
- **Follow**: jumps to each edit as it lands. Picking a file yourself pauses it.
- **Compare with**: uncommitted changes, a checkpoint you set (survives the agent
  committing), or the branch you forked from.
- Split, unified and full-file views, word-level highlights, find, ignore whitespace.

Keys: `↑ ↓` files, `N P` changes, `1 2 3` views, `F` follow, `W` whitespace,
`Ctrl+F` find, `Ctrl +/-` code size, `F5` refresh, `Ctrl+O` open, `Ctrl+,` settings, `F1` help and colour legend.

## Build

    cargo build --release        # target/release/watch.exe
    cargo test

`watch.exe --register` and `--unregister` add and remove the Explorer menu entry.
Settings and window position live in `%APPDATA%\Watch`; a crash leaves `crash.log` beside it.

## How it fits together

| File | Role |
| --- | --- |
| `engine.rs` | Watches the folder, runs `git status`, records edits, keeps checkpoints |
| `loader.rs` | Loads and diffs the selected file off the UI thread |
| `git.rs` | Read-only git calls; never takes locks an agent might need |
| `store.rs` | Compressed in-memory file history with a size cap |
| `diff.rs`, `syntax.rs` | Line and word diffs, row layout, syntax colours |
| `view.rs` | The diff canvas, which only draws visible rows |
| `session.rs`, `app.rs`, `widgets.rs`, `theme.rs` | Project state and UI |
| `placement.rs` | Remembers each project's window position and fits it to the screen |
| `windows.rs` | One window per project, and locks shared between windows |
| `agents.rs`, `shell.rs` | Finds running agents; Explorer menu and editors |
