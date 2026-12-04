# Changelog

All notable changes are documented here, following [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and [Semantic Versioning](https://semver.org/).

## [Unreleased]

The first release.

### Added

- **Open photos:** local folders (RAW, DNG, JPEG, TIFF, HEIC) or Immich albums and time ranges, with saved sessions and RapidReady launch handover.
- **GPS sources:** GPX, KML/KMZ, FIT, GeoJSON, Google Timeline, NMEA, CSV, phone photo folders, Dawarich (with one-click loading in step 2), and Immich, combined by priority with track cleaning and coverage timeline.
- **Matching:** live camera clock slider (all photos, per camera, or per day), phone-photo shift suggestions, manual placement (search, coordinates, map links, click, lasso, merge), and undo/redo.
- **Writing:** XMP sidecars for Lightroom, darktable, RapidRAW, and RapidReady, with offline GeoNames place names and local time zones. Native GPS embedding for JPEG, HEIC/HIF, DNG, TIFF, and opt-in Sony ARW, Nikon NEF/NRW, and Canon CR2/CR3 (ExifTool fallback for extra raw formats and unusual layouts), plus Immich write-back and byte-exact one-click undo.
- **Privacy and safety:** saved places, privacy zones (nearby stand-in or omit), atomic writes preserving existing metadata and permissions, system keychain storage, and zero telemetry.
- **CLI and NAS:** `rapidlocate tag`, `watch`, and `inspect`, TOML config, `--embed-raw`, static Linux binary, and Docker image.
- **Desktop app:** English and German UI, WCAG 2.2 AA accessibility, light/dark themes, in-app help (F1), and installers for macOS, Windows, and Linux with SHA-256 checksums and build attestations.
