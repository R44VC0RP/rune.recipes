# Graft

This was an experiment to see if an Agent Swarm (DeepSeek v4.1) could rebuild Github Desktop but using Rune. This was done in a single night and is not polished at all

A native, GPU-rendered recreation of GitHub Desktop built in Rust with [Rune](https://github.com/anomalyco/rune) for macOS, Windows, and Linux.

Mirrors GitHub Desktop's 1:1 layout and workflow (50px toolbar, Changes/History sidebar, interactive partial-staging diff gutter, slide-down foldouts, 3-column History pane, worktrees, pull requests, and conflict resolution) using the Rune design system (`Inter` + `IBM Plex Mono`, flat hairlines, and critically-damped springs).

## Highlights

- **Fast & lightweight:** ~31 MB stripped native binary (vs ~677 MB Electron bundle), zero I/O on the UI thread at launch (~6–11 ms first frame, ~0.58 ms median frame CPU, 0 ms idle draw).
- **Changes & partial staging:** `git status --porcelain=v2 -z`, file checkboxes, interactive click/drag **line- and hunk-level partial staging** (`git apply --cached`), stashing with Stash Diff Viewer, Co-Authors, Amend, `#`/`@` autocomplete, and Undo Commit (`git reset --soft HEAD~1`).
- **Virtualized diff viewer:** Unified and Split (side-by-side) modes, 80-language syntax highlighting (`rune-kit`), word-level intra-line diff highlights, hide whitespace, expandable context, Image Diff (2-Up, Swipe, Onion Skin, Difference), binary/submodule/large-file guards.
- **History & commit rewriting:** Virtualized commit list, full-history search, Compare to branch (Behind / Ahead), 3-column commit details, drag-to-squash / reorder / cherry-pick, revert, reset (soft/mixed/hard), detached checkout, and tags.
- **Branches, Worktrees & GitHub:** Branch CRUD, `git merge-tree` live conflict preview, merge / squash-merge / rebase, conflict resolver (Open in Editor / Use Ours / Use Theirs / Continue / Abort), full Git Worktrees (list, create, switch, rename, lock/unlock, delete, prune), Pull Requests & CI Check Runs (with workflow re-run), and `gh` CLI / PAT / GitHub Enterprise authentication.
- **Cross-platform:** macOS (native traffic lights), Windows (custom rounded caption buttons), Linux (GNOME-style header controls), plus platform-native editor, terminal, clipboard, file manager, and Trash integrations.

## Workspace layout

- `crates/git-core` — Pure Rust Git subprocess engine (`git_exec`, `status`, `diff`, `history`, `branch_ops`, `commit_ops`, `remote_ops`, `github`, `persist`, `model`).
- `apps/desktop` — Native Rune desktop UI (`main`, `state`, `theme`, `icons`, `toolbar`, `foldouts`, `changes`, `history`, `diff_view`, `dialogs`, `worker`).

## Building

```sh
cargo run --release -p graft
```

Open a specific repository directly:

```sh
cargo run --release -p graft -- /path/to/repo
```

Render headless verification snapshots:

```sh
cargo run -p graft -- --scene changes-dark --size 1280x820 --scale 2 --settle --snap out.png
```

## License

MIT
