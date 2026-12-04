# Command line and NAS

`rapidlocate` runs the same core headless for scripts, servers, and NAS setups.

```sh
rapidlocate tag [OPTIONS] [PATH]...     # tag photos once
rapidlocate watch [OPTIONS] [PATH]...   # watch folders and tag new photos
rapidlocate inspect FILE...             # print capture time, camera, and GPS as JSON
rapidlocate info                        # print build info as JSON
```

## Installing

On Linux x86_64 without Docker, install the static release binary (verified against `SHA256SUMS`):

```sh
curl -fsSLO https://raw.githubusercontent.com/sebastian-xyz/RapidLocate/main/scripts/install-cli.sh
less install-cli.sh
sh install-cli.sh                  # latest release (or --version 1.0.0)
sh install-cli.sh --attestation    # also verify GitHub build attestation (needs gh)
```

On other platforms, build from source with `cargo build --release -p rapidlocate-cli`.

## Examples

```sh
# Tracks into XMP sidecars (camera clock +01:00)
rapidlocate tag --track day1.gpx --track day2.kml --tz +01:00 ~/Pictures/Lisbon

# Preview changes with a -37 s clock shift
rapidlocate tag --dry-run --shift -37 --track day1.gpx ~/Pictures/Lisbon

# Use phone photos as track and detect clock shift automatically
rapidlocate tag --photos ~/Pictures/Phone --auto-shift ~/Pictures/Lisbon

# Per-camera, per-day clock shift
rapidlocate tag --track day1.gpx --camera-shift "FUJIFILM|X-T5@2026-11-15=3600" ~/Pictures/Lisbon

# Embed into JPEG/HEIC/DNG/TIFF and omit positions within 300 m of home
rapidlocate tag --track day1.gpx --embed --privacy-zone 38.7223,-9.1393,300 ~/Pictures/Lisbon

# Fetch points from Dawarich using an environment variable for the key
RAPIDLOCATE_DAWARICH_KEY=… rapidlocate tag --dawarich https://dawarich.example.org ~/Pictures/Lisbon
```

## Key options

Run `rapidlocate tag --help` for the full list.

| Option | Purpose |
| --- | --- |
| `--track FILE`, `--photos DIR`, `--dawarich URL`, `--immich URL` | Track sources (repeatable). Service keys come from `RAPIDLOCATE_DAWARICH_KEY` / `RAPIDLOCATE_IMMICH_KEY` or a key file in TOML, never from CLI flags. |
| `--tz +-HH:MM` | Fallback camera time zone for photos without a stored offset. |
| `--shift SECONDS`, `--auto-shift`, `--camera-shift SPEC` | Clock adjustment. `SPEC` is `MAKE\|MODEL[\|SERIAL][@YYYY-MM-DD]=SECONDS` (matching `inspect`). |
| `--overwrite` | Replace positions photos already have. |
| `--embed`, `--embed-raw`, `--exiftool PATH` | Embed into JPEG, HEIC, DNG, TIFF, and with `--embed-raw` into ARW, NEF, NRW, CR2, CR3 natively (ExifTool handles extra raw formats). |
| `--naming standard\|darktable` | Sidecar naming convention. |
| `--place-names DIR`, `--time-zone` | Offline GeoNames place names from `DIR`, and local capture time zone. |
| `--privacy-zone LAT,LON[,RADIUS]` | Omit positions within `RADIUS` metres (default 500). Nearby stand-in points require the TOML config. |
| `--raw`, `--max-accuracy`, `--max-speed`, `--smooth`, `--stay-radius`, `--stay-min`, `--max-gap` | Track cleaning options. |
| `--dry-run` | Print JSON report without writing anything. |

Reports are printed as JSON to stdout. Exit code is `1` if any photo, folder, or track fails.

## Configuration file

Pass a TOML file via `--config` or `$RAPIDLOCATE_CONFIG` (CLI flags override config values, and unknown keys fail). Full example: [`docker/rapidlocate.example.toml`](../docker/rapidlocate.example.toml).

```toml
photos = ["/photos"]
tracks = ["/photos/tracks/2026.gpx"]
photo_folders = ["/photos/phone"]
tz = "+01:00"
auto_shift = true

[dawarich]
url = "https://dawarich.example.org"
key_file = "/run/secrets/dawarich_key"   # or key_env = "DAWARICH_KEY"

[[privacy_zone]]
lat = 38.7223
lon = -9.1393
radius = 500
stand_in = [38.7253, -9.1393]
```

## Watching folders and Docker

`rapidlocate watch` polls folders every minute (working reliably on network shares), waits until new photos finish copying (30 s unchanged), and retries unmatched photos hourly for 48 hours. Adjust with `--interval`, `--settle`, `--retry-hours`, or `--once`.

The container image `ghcr.io/sebastian-xyz/rapidlocate-cli` includes ExifTool for extra raw formats. [`docker/compose.yml`](../docker/compose.yml) runs `watch` as a non-root user in a read-only container with Docker secrets. Copy [`docker/rapidlocate.example.toml`](../docker/rapidlocate.example.toml), adjust the paths, and start the stack.
