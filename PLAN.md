# HerCode Multi-Agent Collaboration Plan

Based on reading the actual architecture of [`herdrdev/herdr-core`](https://github.com/herdrdev/herdr-core) (`SKILL.md`, `hc 0.1.23`), [`Maidang1/hergo`](https://github.com/Maidang1/hergo) (`docs/implementation.md`, `status.rs`), and [`herdrdev/herdr`](https://github.com/herdrdev/herdr).

## Core Architecture Principle

- **Authority split:** `herdr-core` (`hc`) owns **terminal lifecycles, `$HC_TERMINAL_ID`, parent-child hierarchy, `hc send`/`hc wait` message delivery, OSC 7501 status reports, and versioned workspace docs (`doc.get`/`doc.set`)**. HerCode owns **the editor, Git/diff, file tree, fast rendering, and human attention/review UX**.
- **Blast-radius rule:** keep protocol, state folding, and collaboration RPCs inside `crates/hercode-core/`; keep UI inside `crates/winc-app/src/{app,view}/hercode.rs`.

## What We Observed From `herdr-core` & `hergo`

1. **Agent-to-agent talking (`herdr-core` native):**
   - Every terminal gets `$HC_TERMINAL_ID` automatically.
   - A lead agent spawns a child with `hc run --bg --name <role> --cwd <wt> <template|agent> "<task>. Report with hc send $HC_TERMINAL_ID."`
   - Messages arrive inside the recipient's input wrapped as `<hc from="t3 lead">...</hc>`.
   - `hc wait --children any|all` wakes the parent on news, questions, errors, or exits — **zero polling**.
2. **Structured status (`OSC 7501`, per `hergo/status.rs`):**
   - Raw fields: `state` (`idle`/`working`/`done`/`blocked`/`error`), `kind` (`permission`/`question`/`auth`), `progress`, `msg`, `app`, `title`.
   - Never guess agent status from screen text.
3. **Resilience & layout ownership (`hergo/implementation.md`):**
   - State connection and attach streams are independent; `events.subscribe` drives authoritative updates.
   - Closing a tab/window **detaches**; killing a terminal requires explicit user action (`terminal.kill` + `terminal.rm`).
   - Workspace layout state is stored via `doc.get` / `doc.set` (Hergo uses `herdr-ui.state`; HerCode will use `hercode.state`).

## Phased Roadmap

### Phase 1 — Complete `hercode-core` Collaboration Primitives (this round)
- Enrich `AgentInfo` with `parent`, `title`, `turn`, `status_{kind,msg,app,task,progress}`, `labels`, `template`.
- Handle JSON-RPC notifications (`events.subscribe`) and `terminal.removed` / upsert deltas reliably.
- Add RPC methods: `send_text` (`terminal.send`), `read_screen` (`terminal.read`), `interrupt_terminal` (`terminal.interrupt`), `remove_terminal` (`terminal.rm`), `label_terminal` (`terminal.label`), `list_templates` (`templates.list`), `doc_get` / `doc_set`.
- Tag terminals spawned by HerCode with `labels: { "hercode.repo": "<repo_name>" }`, plus optional `parent` & `name`.

### Phase 2 — Agent Tree, Filters, Status Details & Safe Lifecycle UX (this round)
- **Filter bar** in Agents sidebar: `全部` / `待办` / `运行` / `当前` (`hercode.repo` or matching `cwd`).
- **Parent → Child visual tree** (`└` nesting) so delegation chains are readable at a glance.
- Show **OSC 7501 details** (`permission` / `question` / `auth` / `msg` / `task`) in amber when `Attention`.
- Explicit hover actions on rows: `■` (interrupt turn) and `×` (kill & remove), keeping tab close as safe detach.
- Manual `↻` refresh button alongside `+` new persistent terminal.

### Phase 3 — Editor ↔ Agent & Agent ↔ Agent Handoff (next)
- **One-click context handoff:** shortcut / context menu in editor & Git diff to `hc send` selected lines (`path:L10-L25` + snippet or diff hunk) straight to the focused or picked Agent.
- **Quick Send bar** in Agents sidebar to message any agent (or broadcast to a parent's children) without leaving the code/diff view.
- **Spawn Sub-Agent sheet:** pick template (`hc templates`) or agent CLI (`claude` / `codex` / `agy`), optional parent (`$HC_TERMINAL_ID`), target worktree, and initial task.

### Phase 4 — Workspace Persistence (`hercode.state`) & Auto-Reconnect (next)
- Persist repo → tab address mappings via `doc.get` / `doc.set` (`hercode.state`) so reopening HerCode automatically re-attaches the exact live `hc` sessions.
- Add exponential backoff reconnect (`250ms` → `5s`) keeping stale agent lists visible while `hc` restarts.

### Phase 5 — Ready-Made Multi-Agent Templates & Worktree Flow
- Ship starter templates under `~/.config/herdr-core/templates/` (`implementer.md`, `reviewer.md`, `debugger.md`) pre-configured to report back via `hc send $HC_TERMINAL_ID` and respect read-only/write boundaries.
- Pair each delegated task with an isolated `git worktree` so parallel agents never collide on files, and let clicking an Agent switch both its terminal tab and HerCode's file tree/diff view.
