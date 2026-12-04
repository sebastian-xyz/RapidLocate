# Security policy

RapidLocate handles location data that reveals where people live and travel. Please report vulnerabilities privately.

## Reporting

Use GitHub's **private vulnerability reporting** (Security tab -> *Report a vulnerability*). Please do not open public issues for security problems. Expect a response within 7 days. Only the latest release receives security fixes.

## Threat model

RapidLocate defends against hostile input files (tracks, photos, sidecars), compromised servers, untrusted webview content, and other local users. Compromised OS kernels, physical access, and code already running as the same user are out of scope.

- **Untrusted files:** all readers enforce strict size limits before allocating (`fsutil::read_limited`). XML disables entity expansion, and ZIP entries inflate in memory only with size caps. Panicking decoders (`rawler`, `fitparser`) run inside `catch_panics`, and `tiff_check` validates TIFF entry sizes before `rawler` reads them.
- **Safe writing:** sidecars are merged atomically and never overwritten if unreadable, read-only, hard-linked, or modified concurrently. Native photo embedding uses bounded reads, never moves existing image data, verifies disjointness before zero-wiping old GPS blocks, refuses embedded XMP GPS tags on privacy stand-in writes, validates read-back before atomic rename, and verifies SHA-256 on byte-exact undo.
- **Network and keys:** the webview has no direct network access. Rust enforces HTTPS for public hosts (plain HTTP only on `localhost` and private local networks), blocks cross-host redirects, pins self-signed certificates by SHA-256 fingerprint, and sends API keys only in headers. Keys live in the OS keychain (CLI: key file or environment variable), never in logs or settings files.
- **Untrusted webview and external tools:** Tauri capabilities expose only RapidLocate's own commands with strict CSP and a navigation guard. Paths and executables are validated in Rust. ExifTool (version 12.38+, optional fallback only) runs without a shell, with `-config ""`, `--`, an allowlisted environment, an 8 MiB output cap, and a 60 s timeout.
- **Local privacy:** app data folders use `0700` and files use `0600`. Damaged settings files are backed up and block writing until reviewed so privacy zones cannot be lost silently. Logs never record coordinates, keys, or search queries.
- **Verification:** `crates/rapidlocate-core/tests/robustness.rs` fuzzes parsers and native photo writers with random and mutated inputs (256 cases per test in CI, 50,000 nightly). Dependencies enforce a 14-day cooldown (see [CONTRIBUTING.md](CONTRIBUTING.md#dependencies)).

## Known limitations

- **Crafted RAW files in non-TIFF containers:** `rawler` parses Canon CR3/CRW, Fujifilm RAF, Minolta MRW, and maker notes without `tiff_check`, so a crafted file claiming gigabytes can abort the process (denial of service, no data loss). Move the offending file out of the folder, and restrict `watch` folders to trusted devices until fixed upstream in `rawler`.
- **Unsigned installers:** desktop bundles are not code-signed yet. Verify downloads using `SHA256SUMS` and GitHub build attestations.
- **Transitive advisories:** unmaintained/unsound advisories in unavoidable Linux GTK/D-Bus crates and `chrono` (under `rawler`/`fitparser`) are documented in `deny.toml` with no known exploit path.
