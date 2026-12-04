# User guide

RapidLocate geotags photos in three steps: **open photos → match → apply**. Press **F1** inside the app for a quick summary.

**Contents:**
- [Install](#install)
- [1. Open photos](#1-open-photos) 
- [2. GPS sources and matching](#2-gps-sources-and-matching) 
- [3. Write and undo](#3-write-and-undo) 
- [Privacy](#privacy) 
- [Troubleshooting](#troubleshooting)

## Install

Download the installer for your platform from the [releases](https://github.com/sebastian-xyz/RapidLocate/releases) page (`.dmg` for macOS, `-setup.exe` for Windows, `.deb` or AppImage for Linux).

Each release includes `SHA256SUMS` and GitHub build attestations:

```sh
sha256sum -c SHA256SUMS --ignore-missing
gh attestation verify RapidLocate_1.0.0_amd64.deb --repo sebastian-xyz/RapidLocate
```

### Optional helpers

| Feature | Requirement | Without it |
| --- | --- | --- |
| HEIC previews | macOS: built in. Windows: "HEIF Image Extensions" and "HEVC Video Extensions" (Microsoft Store). Linux: `libheif1` and `libheif-plugin-libde265`. | HEIC shows a placeholder, geotagging still works. |
| Embedding into extra raw formats (ORF, RW2, PEF, RAF, ...) | [ExifTool](https://exiftool.org) 12.38 or newer (found on `PATH` or chosen in step 3). | JPEG, HEIC, DNG, TIFF, ARW, NEF/NRW, and CR2/CR3 work natively. Other raw formats get XMP sidecars only. |

### Settings

Open **Settings** (gear icon, or Ctrl+, / ⌘,) to configure theme, language (English or German), subfolder scanning, sidecar naming, track cleaning, and saved places.

![The settings](images/settings.png)

## 1. Open photos

In step 1, choose a local folder, drag and drop a folder or photos onto the window, or reopen one from **Recently opened**. RapidLocate reads capture time, time zone offset, camera make/model/serial, and any existing GPS data without modifying files. Work is saved per folder until you write.

- **Immich:** click **Choose album or time ...** to open an album or time range directly from your [Immich](https://immich.app) server. Nothing is downloaded to disk, and positions write back to Immich in step 3.
- **RapidReady / scripts:** right-click selected photos in [RapidReady](https://github.com/on370/rapidready) -> **Geotag in RapidLocate**, or launch `rapidlocate-app <folder|photos...>`.

## 2. GPS sources and matching

Click **Load track ...** for track files, click a configured **Dawarich** button to fetch points in one click, or open **Sources ...** to manage all sources and check coverage.

![The sources screen](images/sources.png)

### Supported sources

- **Track files:** GPX, KML/KMZ, FIT, GeoJSON, Google Timeline JSON (phone export or Takeout, streamed up to 4 GiB), NMEA, and CSV.
- **Phone photos (folder):** turns geotagged phone photos into track points. If the open folder already contains geotagged phone photos, step 2 offers to use them directly.
- **Dawarich:** enter your server URL and API key (Account -> API key). RapidLocate fetches only points around your photos' capture times. Once connected, Dawarich appears directly as a one-click button in step 2.
- **Immich:** requires Immich 2.0+ and an API key (`asset.read` for tracks, plus `album.read`, `asset.view`, and `asset.update` for opening albums and writing back). Optionally filter to specific phone devices.

![Connecting Dawarich](images/dawarich.png)

Active sources combine by priority from top to bottom: the higher source wins on overlap, and lower ones fill gaps. The **Coverage** strip marks photos without coverage in red.

### Track cleaning

Configured under Settings -> **Track cleaning** (live preview on the map):

| Setting | Default | Effect |
| --- | --- | --- |
| Inaccurate points | 100 m | Drops low-accuracy points (such as cell-tower fixes). |
| Jumps | 300 km/h | Drops single-point spikes that require impossible speed and return (flights remain). |
| Smoothing | off | Averages positions over a time window to reduce jitter. |
| Stays | 25 m / 3 min | Pins all photos taken during a stay to one spot. |

### Matching and camera clock

RapidLocate interpolates each photo's UTC capture time between the nearest track points (across gaps up to 30 minutes and 5 km, up to 12 hours while stationary within 100 m, and up to 2 minutes before/after track ends). Dot colours show confidence: **green** (exact, <= 15 s or 25 m), **amber** (approximate, <= 2 min or 250 m), **red** (uncertain), **violet** (manual), and **white** (existing).

- **Camera clock slider:** drag to align pins with the track (all cameras, one camera, or one camera on a single day under **Applies to**). If phone photos are present, RapidLocate suggests the clock offset automatically.
- **Time zones:** photos without a stored UTC offset use your computer's local time zone on the photo's date (or `--tz` on the CLI). Wrong camera time zones can also be fixed with the clock slider.
- **Place by hand:** select photos in the list, on the map, with the **Lasso**, or on the timeline, then use **Search** (place names via OpenStreetMap, pasted coordinates, or map links), **Set location** (map click), or **Merge**. Undo/redo with Ctrl/⌘+Z and Ctrl+Y / ⇧⌘Z.

## 3. Write and undo

Step 3 previews everything to be written before touching any file.

![Step 3 before writing](images/apply.png)

- **XMP sidecars (always):** created or merged next to each photo while preserving ratings, keywords, and edits. Supports Lightroom/RapidReady naming (`DSCF0001.xmp`) and darktable naming (`DSCF0001.RAF.xmp`).
- **Also into the image files (optional):** embeds GPS directly into JPEG, HEIC/HIF, DNG, and TIFF, plus Sony ARW, Nikon NEF/NRW, and Canon CR2/CR3 when **Raw files too** is enabled. RapidLocate writes these natively without moving existing data, keeps camera direction (unless in a privacy zone), verifies by reading back before replacing the original, and preserves permissions and extended attributes. Extra raw formats and unusual layouts fall back to ExifTool when installed.
- **Immich:** writes positions back via the Immich API without touching local files.
- **Optional extras:** offline **Place names** from GeoNames (~11 MB, downloaded once on request) and **Capture time with local time zone** (built-in boundaries).
- **Existing positions:** **Keep** by default, or **Overwrite** to replace them.
- **Undo:** every change is journaled beforehand, including after a crash or cancel. One click restores sidecars and embedded files byte for byte, skipping anything modified by another program in the meantime. Immich restores earlier positions (photos that had none keep the new one because Immich cannot clear coordinates).

## Privacy

- **Saved places and privacy zones:** star any search result or coordinate to save it. Mark a saved place as a privacy zone (100 m to 5 km) to replace real coordinates with either a fixed random **nearby point** (at least half the radius away) or **no location**. Zones apply to sidecars, embedded files, and Immich.
- **Connections and keys:** HTTPS is required for public servers, while plain HTTP is allowed on `localhost` and private local networks. Self-signed certificates are pinned by SHA-256 fingerprint after confirmation. API keys live only in the OS keychain (macOS Keychain, Windows Credential Manager, Linux Secret Service).
- **Network traffic:** only OpenStreetMap map tiles, Nominatim place searches you submit, the optional one-time GeoNames download, and servers you configure leave your machine. No telemetry, update checks, or crash reports.

## Troubleshooting

- **Pins sit beside the track / off by whole hours:** adjust the **Camera clock** slider (or use **Applies to** for a single camera or day).
- **Lightroom does not show positions:** use **Metadata -> Read Metadata from Files** with standard sidecar naming (`DSCF0001.xmp`).
- **A photo app shows no GPS for JPEGs:** enable **Also into the image files** in step 3.
- **"Other files need ExifTool" / "cannot write into ... itself":** install [ExifTool](https://exiftool.org) 12.38+ or point to it with **Choose ExifTool ...**. The XMP sidecar always receives the position either way.
- **"Not encrypted" for a server URL:** use HTTPS for public servers. Plain HTTP is only allowed on `localhost` and private local networks.
- **"The system keychain is not available" (Linux):** install and unlock GNOME Keyring or KWallet.
- **Read-only, hard-linked, or changed-meanwhile files:** RapidLocate never overwrites protected files, hard-linked files, or sidecars saved simultaneously by another app.
- **App closes when opening a folder:** see the known rawler limitation in [SECURITY.md](../SECURITY.md#known-limitations). Report other issues with the log file from `~/.local/share/io.github.sebastian-xyz.rapidlocate/logs` (Linux), `~/Library/Logs/io.github.sebastian-xyz.rapidlocate` (macOS), or `%LOCALAPPDATA%\io.github.sebastian-xyz.rapidlocate\logs` (Windows). Logs contain no coordinates.
