# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository. It is the single source of agent guidance: `AGENTS.md` and `GEMINI.md` only point here, so change rules in this file.

## Build & Run Commands

```bash
# Build release
cargo build --release

# Run application
cargo run --release

# Build with hot-reload (debug feature)
cargo build --features debug
cargo run --features debug

# Include the experimental WGPU heatmap (hidden from the UI)
cargo build --features shader-heatmap

# Tests (use --no-fail-fast to see every failing suite, not just the first)
cargo test --workspace --no-fail-fast

# Also run the #[ignore]d tests that hit live exchanges (CI skips them)
cargo test --workspace --no-fail-fast -- --include-ignored

# Lint (must pass with no warnings)
cargo clippy --workspace --all-targets --all-features -- -D warnings

# Format check
cargo fmt --all -- --check --verbose

# Auto-format
cargo fmt --all
```

## System Dependencies

- **Linux**: `sudo apt install build-essential pkg-config libasound2-dev libfontconfig1-dev libxcb-render0-dev`
- **macOS**: `xcode-select --install`
- **Windows**: None required

## Architecture

Hawk Terminal is a desktop crypto charting application built with Rust and the Iced GUI framework (Elm-inspired MVU architecture).

### Workspace Structure

- **hawk-terminal** (main): GUI application using Iced - handles windows, panes, user interaction, in-app updater (`src/updater.rs`)
- **data** (`hawk-data`): Data structures, state management, configuration, layout persistence
- **exchange** (`hawk-exchange`): Exchange adapters for Binance, Bybit, Hyperliquid, OKX, MEXC, Coinbase (plus the Bitcoin Counterflow open-interest source and API trade-history import)
- **indicator-engine**: Scripted indicator language (parser, compiler, runtime), CLI tools and the deterministic `catalog.json` generator

### Key Patterns

**State Management**: `SavedState` serializes to `saved-state.json` in user data directory. Layout configurations use UUID-based IDs with nested Split/Leaf pane hierarchies.

**Event Flow**: All app events flow through a `Message` enum. Market data arrives via `exchange::Event` from WebSocket streams. Each chart pane maintains independent state.

**Exchange Abstraction**: The `Adapter` trait abstracts exchange differences. Uses `fastwebsockets` for real-time data and `reqwest` for REST APIs with rate limiting.

**Data Aggregation**: Supports time-based (candlesticks) and tick-based (footprints) aggregation across multiple chart types: Heatmap, Kline, Footprint, Ladder, Time & Sales, Comparison.

### Code Style

- Line width: 100 characters (rustfmt.toml)
- Clippy (`clippy.toml`): `too-many-arguments-threshold = 16`, `enum-variant-name-threshold = 5`
- Uses `rustc-hash` (FxHashMap) and `sonic-rs` for performance

## Critical Invariants (DO NOT VIOLATE)

1. **Trade cache currency**: `SizeUnit::Base = 0`. Tick caches (`.bin`, `.fst`), footprints and CVD are stored and computed in Base units (coin count). Never serialize `qty * price`; convert to Quote only at the presentation layer. The adapters give trades in the unit the user chose, so every trade size is made by `TickerInfo::shown_qty` (never rounded), inverse markets are shown in USD in either mode and stored in contracts, and every cache file is read and written through `trades_as_shown` / `trades_to_store` in `exchange/src/trades/cache.rs`; footprint files are not used in quote mode. An aggregated footprint never writes the tick file of its ticker.
2. **Installer isolation**: `installer.iss` must never write into `{userappdata}` (`saved-state.json`, `drawings.json`, `alerts.json`, ...). Initial state is created at runtime by `SavedState::default()` or migrated from the legacy folder.
3. **Legacy migration**: keep `ensure_migration_from_legacy` in `data/src/lib.rs`. `data_path()` calls it: when `%APPDATA%\hawk-terminal` is missing or its `saved-state.json` is missing or an empty stub (<= 2 bytes), layouts, drawings, alerts, journal and cache are copied from `%APPDATA%\flowsurface` over missing files and stubs, the state last. With a real `saved-state.json` the folder is in use and nothing is copied: a 2-byte list there is one the user emptied.
4. **Heatmap renderer**: the CPU Canvas heatmap is the default; the experimental WGPU `ShaderHeatmap` stays hidden and is compiled only with the `shader-heatmap` cargo feature (off by default; `--all-features` in CI still builds it). Without the feature, saved or requested `ShaderHeatmap` panes open as the canvas heatmap.
5. **Updater trust**: `updater::download_installer_file` must keep refusing releases without a valid `sha256`, URLs outside the project's GitHub release/site paths, and checksum mismatches. `release.yaml` must keep writing `sha256` into `version.json`. Installers and archives are published only as GitHub Release assets; never commit binaries to the site (`direct_site_url` stays `null`).
6. **Secrets**: exchange API keys/secrets for trade import live in memory only. Never persist or log them; `ImportCredentials` has a redacting `Debug` impl, keep it.

## Conventions

- Persist JSON through `data::write_json_to_file` (atomic, fsynced). Load lists through `load_json_list`: unparsable files are moved to `*_corrupt_<ts>` rather than silently replaced by defaults, and a file that could not be read is moved aside by the next save instead of being overwritten (`mark_unread`). Problems reach the user through `data::take_load_problems`.
- Market streams connect through `connect::WsConnection`: it answers pings, ends a silent connection and gives messages with `next_text`, which `tokio::select!` may drop. Never read frames straight from a socket inside `select!`.
- Sizes an exchange gives in contracts are converted only by `TickerInfo::stored_from_contracts` (trades) and `contracts_as_shown` (candles, order books).
- Do not `unwrap()` on data from the network or disk; return `AdapterError::ParseError` (the stream loops ignore `Err`).
- Tests must not depend on the current date or hardcode "today"; test production functions, not copies of their logic.
- A test that reaches a live exchange gets `#[ignore = "network: ..."]`. CI (`test.yml`, and the `test` job that gates every build in `release.yaml`) runs `cargo test --workspace --locked` without them.
- Line endings are LF everywhere, enforced by `.gitattributes` (`* text=auto eol=lf`). Do not write CRLF; if an editor does, `git add --renormalize .` fixes it. The one-off normalization commit is listed in `.git-blame-ignore-revs`.
- `cargo fmt --all -- --check` is clean and CI enforces it; run `cargo fmt --all` before committing.
- Large modules keep their unit tests in a sibling `tests.rs` (`mod tests;`), e.g. `src/chart/kline/tests.rs`; `src/chart/kline/` also holds the split-out drawing and event-handling code.

## Roadmap

- `ROADMAP.md` (Ukrainian) is the work queue: active tasks, decisions and release progress. Update its summary matrix when a task changes state.
- `ROADMAP_ARCHIVE.md` holds the closed tickets; move finished items there instead of growing `ROADMAP.md`.
