# Contributing

A few rules keep RapidLocate small, readable, and safe.

## Setup and checks

Requirements: Node.js (see `.nvmrc`), Rust via [rustup](https://rustup.rs) (pinned in `rust-toolchain.toml`), and the [Tauri prerequisites](https://v2.tauri.app/start/prerequisites/). On Linux, run `scripts/setup-linux.sh --tests` to install system packages including `libheif-dev` and ExifTool.

```sh
npm ci
npm run tauri dev                         # desktop app with hot reload
cargo run -p rapidlocate-cli -- info      # CLI
```

CI checks:

```sh
npm run format:check && npm run lint && npm run typecheck
npm run build                             # embeds ./dist into the app crate
cargo fmt --all --check
cargo test --workspace                    # also regenerates src/bindings
cargo clippy --workspace --all-targets -- -D warnings
npm test && npm run check:i18n && npm run check:licenses
node scripts/check-dependency-age.mjs --base origin/main
```

Release builds use `scripts/build.sh` (Linux/macOS) or `scripts/build.ps1` (Windows). End-to-end tests on Linux require `webkit2gtk-driver` and a display (`npm run e2e:build && npm run test:e2e`).

## Code rules

- **Scope and style:** one topic per PR, [Conventional Commits](https://www.conventionalcommits.org/), English for code/comments/docs, and user-visible changes recorded in `CHANGELOG.md`.
- **Architecture:** all domain logic lives in `crates/rapidlocate-core`. The desktop app (`src-tauri`) and CLI (`crates/rapidlocate-cli`) only call it.
- **Safety:** no `unsafe` code (except the three system HEIC decoders in `crates/rapidlocate-core/src/heic/`). No `unwrap()` outside tests. Errors are typed with `thiserror` and carry an `ErrorCode` translated in every `locales/` file.
- **IPC and frontend:** types crossing IPC derive `ts_rs::TS` (commit regenerated files in `src/bindings`). Read Zustand stores via selectors or `useShallow`, never the whole store. Run heavy Tauri commands off the main thread (`async fn` / `blocking`).
- **Untrusted webview:** paths, URLs, and executables are validated in Rust (see [SECURITY.md](SECURITY.md)).
- **Tests:** generate photos and tracks with `crates/rapidlocate-testkit` rather than committing binary fixtures. Every parser of external input gets property tests in `crates/rapidlocate-core/tests/robustness.rs`. XMP golden tests live in `crates/rapidlocate-core/tests/golden` (`UPDATE_GOLDEN=1` updates them).
- **Translations and docs:** German uses informal "du", and all locales use `…` and typographic quotes (`npm run check:i18n` checks this). Keep [docs/guide.md](docs/guide.md) and `help.*` in `locales/` in sync for user-visible changes. Manual screenshots come from `RAPIDLOCATE_E2E_SCREENS=/tmp/screens npm run test:e2e` (copied into `docs/images/`).

## Dependencies

- **14-day cooldown:** no package younger than 14 days enters the repo (enforced in `.npmrc`, `.cargo/config.toml`, Dependabot, and `scripts/check-dependency-age.mjs`).
- **Security exceptions:** urgent vulnerability fixes go in `security/dependency-age-exceptions.json` with advisory ID, diff review note, and 14-day expiry.
- **Audits and licences:** `cargo deny check` and `npm audit` run in CI. Licences must be compatible with AGPL-3.0, and unmaintained direct dependencies are replaced. Install scripts are disabled (`npm ci`), and GitHub Actions are pinned to commit SHAs.

## Performance budgets

Core budgets live in `crates/rapidlocate-core/tests/budgets.rs` (opening 1,000 RAWs < 3 s, writing 1,000 sidecars < 2 s, 340 MiB Google Timeline < 15 s, LAN Dawarich day < 2 s) and app budgets in `e2e/flow.test.mjs` (startup < 1 s, clock-slider frame < 16 ms for 5,000 photos). Run `npm run perf` to generate a single-core and all-core report under `release/performance/`.

## Releasing

1. Run `node scripts/set-version.mjs 1.2.3`, review `CHANGELOG.md`, commit, and merge.
2. Tag `v1.2.3` and push. The `release.yml` workflow runs full CI and supply-chain verification, builds all installers and the static CLI, rehearses and scans the container image, and creates a draft release with verified `SHA256SUMS` and build attestations.
3. Verify the draft packages on each OS, then publish the release. Publishing triggers `publish-container.yml` to build, scan, push, and attest the GHCR container image.

Note that Tauri's bundler fetches platform packaging helpers (`linuxdeploy` for AppImage, NSIS on Windows) at bundle time.
