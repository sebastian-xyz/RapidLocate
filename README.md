<img src="docs/assets/icon.png" alt="" width="108" align="right">

# RapidLocate

Geotag photos from GPS tracks in three steps:  
**open photos -> match -> apply**.

RapidLocate matches GPS tracks (GPX, FIT, KML, GeoJSON, Google Timeline, Dawarich, or phone photos) against your camera photos, lets you fix camera clock drift with a live slider, and writes XMP sidecars. Optionally, it also writes directly into JPEG, HEIC, DNG, TIFF, and Sony/Nikon/Canon raw files, or back to Immich. Works with RapidReady, RapidRAW, Lightroom, darktable, and Immich.

## Highlights

- **Open** local folders (RAW, DNG, JPEG, TIFF, HEIC) or Immich albums and time ranges, resuming where you left off.
- **Combine sources** by priority (track files, Dawarich with one-click loading, phone photo folders, Immich) with automatic track cleaning.
- **Match** with a live camera clock slider (per camera and per day), automatic shift suggestions, manual map placement, lasso selection, and undo/redo.
- **Write safely** to XMP sidecars (preserving all existing metadata), optional direct embedding with byte-exact undo, offline GeoNames place names, and local time zones.
- **Stay private** with privacy zones (nearby stand-in or omit), local-only processing, system keychain storage, and zero telemetry.
- **Automate** on a NAS or server with `rapidlocate tag`, `rapidlocate watch`, and a Docker image.

## Install

Download installers for macOS (`.dmg`), Windows (`-setup.exe`), or Linux (`.deb`, AppImage) from the [releases](https://github.com/sebastian-xyz/RapidLocate/releases) page. See the [User guide](docs/guide.md#install) for verification steps and optional helpers.

## Command line quick start

```sh
rapidlocate tag --track day1.gpx --tz +01:00 ~/Pictures/Lisbon
rapidlocate tag --photos ~/Pictures/Phone --auto-shift ~/Pictures/Lisbon
rapidlocate watch --config rapidlocate.toml
```

Photos stay untouched unless `--embed` is passed, and existing GPS positions are kept unless `--overwrite` is set.

## Documentation

- [User guide](docs/guide.md): installation, workflow, GPS sources, privacy, and troubleshooting (**F1** opens a short help in the app).
- [Command line and NAS](docs/cli.md): CLI options, TOML configuration, `watch`, and Docker setup.
- [Contributing](CONTRIBUTING.md): local development, checks, performance budgets, and release process.
- [Security](SECURITY.md): vulnerability reporting, threat model, and known limitations.
- [Changelog](CHANGELOG.md): release history.

## Credits and licence

Map data © OpenStreetMap contributors (ODbL). Optional offline place names from [GeoNames](https://www.geonames.org) (CC BY 4.0). Time zone boundaries from [timezone-boundary-builder](https://github.com/evansiroky/timezone-boundary-builder) (ODbL) via `tzf-rs`.

Licensed under [GNU AGPL-3.0-only](LICENSE).
