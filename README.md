# HerCode

A lightweight, native Rust code editor for running and supervising a herd of coding agents — forked from [Winc](https://github.com/DEEIX-AI/Winc) and designed around [`herdr-core`](https://github.com/herdrdev/herdr-core) (`hc`).

> **Code stays on the desk. Agents stay alive in the background.**

## Current Status

- Based on upstream Winc `v0.3.798` (`upstream/main`).
- Shell isolation in place (`hercode` config/cache/state dirs and single-instance lock/socket), so HerCode runs independently alongside installed Winc.
- Planned architecture: keep Winc's fast editor, Git, LSP, SSH, and `cpui-render` terminal UI intact; plug `herdr-core` (`hc`) in as an external persistent terminal & agent-state backend via a dedicated `crates/hercode-core/` crate.

## Upstream & References

- Editor base: [DEEIX-AI/Winc](https://github.com/DEEIX-AI/Winc) (tracked on `upstream/main` release tags)
  - Preserved upstream docs: [README.winc.md](README.winc.md) · [README.winc.zh-CN.md](README.winc.zh-CN.md)
- Persistent terminal & agent runtime: [herdrdev/herdr-core](https://github.com/herdrdev/herdr-core) (`hc`, Apache-2.0)
- Client protocol & UX reference: [Maidang1/hergo](https://github.com/Maidang1/hergo) (MIT)
- Fork maintenance & blast-radius rules: [AGENTS.md](AGENTS.md)

## Quick Start (macOS dev)

```bash
cargo build --locked -p winc -p winc-pty
./target/debug/winc .
```

## License

Licensed under **GPL-3.0-or-later**, forked from Winc (Copyright 2026 Chenyme and DEEIX AI) and built with CPUI (Apache-2.0). See [LICENSE](LICENSE) and [NOTICE](NOTICE).
