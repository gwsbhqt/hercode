# HerCode — Agent & Fork Maintenance Rules

HerCode forks [DEEIX-AI/Winc](https://github.com/DEEIX-AI/Winc) (`GPL-3.0-or-later`) to evolve a lightweight, native Rust multi-agent code editor powered by [`herdr-core`](https://github.com/herdrdev/herdr-core) (`hc`), drawing UX inspiration from [`hergo`](https://github.com/Maidang1/hergo).

These rules keep upstream tracking (`upstream/main`) low-pain and protect the repo's blast radius.

## 1. Upstream Tracking & Branch Discipline

- **Track `upstream/main` release tags only** (never track `upstream/dev`, which moves too fast and contains unstabilized churn).
- **`herdr-core` (`hc`) is an external daemon, NOT a Rust library dependency.** Talk to it over its 9-byte framed wire protocol on Unix socket / Windows named pipe. Upgrade the `hc` binary independently by watching `herdrdev/herdr-core` tags and `schema/` changes.
- **`hergo` is reference-only.** Observe its releases, `CHANGELOG.md`, and `reference/hc-wire-protocol.md` for protocol pitfalls and interaction ideas; do not merge its GPUI/`tokio` code into this repo.
- **Keep HerCode commits small and grouped by layer** so rebasing or merging new `upstream/main` tags stays trivial:
  1. Docs (`AGENTS.md`, `README.md`, renamed `README.winc*.md`)
  2. Shell isolation & branding (paths, single-instance lock, bundle ID, icon/dev `.app` script)
  3. New `crates/hercode-core/` crate
  4. Thin hooks in `winc-app`
  5. Agent status UI (`app/hercode.rs`, `view/hercode.rs`)

## 2. Blast-Radius Control (Strict Boundaries)

**Core principle: 95% of new code lives in new files/crates. Upstream files only get minimal, obvious seams.**

### Allowed New Locations (zero upstream conflict)
- `crates/hercode-core/` — socket discovery, 9-byte framed wire codec, reconnection, `events.subscribe` stream, Agent state aggregation, attach byte-stream adapter.
  - **Dependency rule:** follow Winc's lean philosophy — avoid pulling `tokio` or heavy `serde` crates into the core workspace; use raw OS threads + `VecDeque` + wake callback (same pattern as `crates/winc-pty/src/host/client.rs`).
- `crates/winc-app/src/app/hercode.rs` — HerCode state & actions.
- `crates/winc-app/src/view/hercode.rs` — Agent status sidebar / indicators / quick jump.
- `scripts/` — local dev helpers (e.g., dev `.app` bundle builder so macOS Dock shows the HerCode name & icon instead of `exec`).

### Allowed Thin Seams in Upstream Files
- `Cargo.toml`: add `hercode-core = { path = "crates/hercode-core" }` under `[workspace.dependencies]` (workspace `members = ["crates/*", "xtask"]` auto-discovers `crates/hercode-core`).
- `xtask/src/dev.rs`: register `hercode-core` in `const LAYERS` (required when adding any internal dependency).
- `crates/winc-app/Cargo.toml`: add `hercode-core.workspace = true`.
- `crates/winc-config/src/files.rs` & `crates/winc-config/src/state.rs`: app config/cache/state dir name (`"hercode"`).
- `crates/winc-app/src/instance.rs`: single-instance lock & socket prefix (`"hercode"` / `"hercode-test"`).
- Dynamic branding & icon hooks (0 edits to upstream `.ftl` or SVG/ICO assets):
  - `crates/winc-app/src/layout/settings/about.rs`: `PRODUCT_NAME = "HerCode"`.
  - `crates/winc-i18n/src/lib.rs`: `rebrand_ftl` hook at `bundle()` load time (replaces standalone capitalized `Winc` → `HerCode`; skips `.winc/`, `winc://`, `WINC_`, comments, upstream theme names, and plugin compatibility messages).
  - `crates/winc-app/src/app/settings/app_icon.rs` & `crates/winc-app/src/app/setup.rs`: embedded `assets/hercode/icon.png` rendered for app icon, About logo, and smooth scale/fade startup splash.
- `crates/winc-app/src/app/terminal/helper.rs`: thin backend router feeding `hc` attach bytes into the existing `winc-pty::term` parser.
- `crates/winc-app/src/app.rs` & `crates/winc-app/src/view.rs`: minimal hook calls (startup, wake, sidebar slot).
- App icon & packaging metadata (`release/common/config.mjs`, icon assets).

### Do Not Touch (0-diff zones)
Unless explicitly required by a real bug, do **not** edit:
- `crates/winc-editor`, `crates/winc-syntax`, `crates/winc-lsp`, `crates/winc-preview`, `crates/winc-backend`, `crates/winc-search`, `crates/winc-vim`, `crates/winc-typeset`, `crates/winc-emoji`, `crates/winc-version`, `crates/winc-watch`
- `crates/winc-app/src/view/terminal.rs` (reuse existing renderer as-is)
- **Never rename internal `winc-*` crates or modules** — only rename user-facing shell identity (display name, icon, bundle ID, config/state/cache dirs, lock/socket prefix).

## 3. Never Delete Upstream Docs & Legal Notices

- **Preserve, don't delete.** When replacing an upstream doc with a HerCode doc, rename the upstream file instead of deleting it (for example: `README.md` → `README.winc.md`, `README.zh-CN.md` → `README.winc.zh-CN.md`).
- **Keep `LICENSE` and `NOTICE` intact.** HerCode is a derivative work of Winc (`GPL-3.0-or-later`) and uses CPUI (`Apache-2.0`). Any redistributed build must remain GPL-3.0 compliant and credit `Chenyme and DEEIX AI`. Do not reuse Winc trademarks/domains.

## 4. Temporary Deviations & Planned Migrations

### Local `iconTheme` loader → revert & migrate after `DEEIX-AI/Winc#1941`
- **Status:** Temporary local feature added while upstream PR [#1941](https://github.com/DEEIX-AI/Winc/pull/1941) (`feat: let plugins provide file icons, insert snippets and control terminals`) is still open.
- **Exact files to revert/remove when #1941 lands on `upstream/main`:**
  - Delete: `crates/winc-app/src/icon_theme.rs`
  - Revert minimal hooks in: `crates/winc-config/src/files.rs` (`icon_themes_dir`), `crates/winc-config/src/config.rs` (`icon_theme`), `crates/winc-config/src/config/fields.rs` (`"iconTheme"`), `crates/winc-app/src/lib.rs` (`mod icon_theme;`), `crates/winc-app/src/app/lifecycle/startup.rs`, `crates/winc-app/src/app/settings/adopt.rs`, `crates/winc-app/src/view.rs` (`draw_file_icon` / `draw_folder_icon`), `crates/winc-app/src/view/workspace/sidebar.rs`, `crates/winc-app/src/view/workspace/panel/tree.rs`, `crates/winc-app/src/view/git/commit/row.rs`, `crates/winc-app/src/view/git/commit/others.rs`, `crates/winc-app/src/view/git/log/files.rs`.
- **Migration steps:**
  1. Revert the temporary `iconTheme` commit cleanly before merging the `upstream/main` release that includes `#1941`.
  2. Convert the local VS Code `pkief.material-icon-theme` extension into a standard `#1941`-compatible plugin using `contributes.fileIcons`, install it under `hercode`'s `plugins/` dir, and drop `"iconTheme"` from `dotfiles/packages/hercode/.../config.json`.
  3. Check whether `#1941` covers folder icons; if it only covers file icons, either accept built-in folder icons or re-add only a minimal folder-icon hook on top of `#1941`.

## 5. Build & Local Verification

- Required toolchain: see `rust-toolchain.toml` (installed via `rustup`).
- Fast dev build (dependencies stay optimized for smooth CPUI rendering):
  ```bash
  cargo build --locked -p winc -p winc-pty
  ```
- Run side-by-side with installed Winc: once shell isolation is in place, `HerCode` uses its own config/state/cache dirs and single-instance lock (`hercode`), so it runs independently alongside `/Applications/winc.app`.
