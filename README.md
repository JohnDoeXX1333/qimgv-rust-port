# qimgv-rs

A fast, low-VRAM Rust port of [qimgv](https://github.com/easymodo/qimgv) built on GTK 4 (`gtk4-rs`) and `libmpv`, designed as a drop-in replacement on Wayland (Hyprland) and X11.

`qimgv-rs` implements all **69 upstream actions** in ~13.4k lines of Rust across 7 crates (vs ~27.9k lines of C++ upstream), reads your existing `~/.config/qimgv/` configuration and shortcuts read-only by default, and shares `~/.cache/qimgv/thumbnails` directly with C++ `qimgv`.

---

## Showcase

### Image Viewer, EXIF Overlay & Thumbnail Strip
Pixel-snapped fractional-scale rendering (`fitNormal` is exact 1:1 on Wayland), live zoom indicator, EXIF metadata overlay, and instant RAM-cached thumbnail strip.

![qimgv-rs image viewer with EXIF overlay and bottom thumbnail strip](docs/screenshots/viewer.png)

### Folder View & Audio Cover-Art Mode
Virtualized `GridView` with shared disk thumbnail cache (including embedded audio cover art) alongside a dedicated cover-art player with an interactive seek and volume bar.

| Folder View | Audio Cover-Art & Media Bar |
| :---: | :---: |
| ![qimgv-rs folder view grid](docs/screenshots/folder-view.png) | ![qimgv-rs audio cover-art view with seek and volume bar](docs/screenshots/audio-view.png) |

---

## Highlights

- **Drop-in `qimgv` compatibility**: Reads `qimgv.conf`, `savedState.conf`, `theme.conf`, `mpv/mpv.conf`, `[Controls]` shortcuts, and `[Scripts]` `@Variant` entries directly. Config files stay read-only unless you pass `--write-config` (atomic writes with `.bak-qimgv-rs` backup and mtime conflict guard).
- **Exact fractional-scale rendering**: Draws images through GTK 4's GSK snapshot pipeline snapped to the physical surface pixel grid (verified 1:1 on 1.6x Wayland outputs). Supports all 5 upstream `scalingFilter` levels (0 to 4), tested against OpenCV 4.13 and Qt 6.12 goldens.
- **Broad format & animation support**:
  - Still rasters: JPEG, PNG, GIF, WebP, BMP, TIFF, ICO, TGA, PNM, QOI (with EXIF orientation for JPEG, PNG, TIFF, and WebP)
  - Modern & vector: JPEG XL (`jxl-oxide`), AVIF/HEIF (`libheif-rs`), SVG/SVGZ (`resvg`), Camera RAW (`rawler`, with embedded preview extraction for fast thumbnails)
  - Animations: GIF, WebP, APNG, and JPEG XL (`jxlAnimation`) with cached per-frame GPU textures and frame stepping
- **Video & audio playback via `libmpv`**:
  - Video renders via libmpv's OpenGL render API with an auto-hiding floating transport bar (play/pause, scrubbable seek slider, clock, mute toggle, volume slider).
  - Audio (`mp3`, `flac`, `ogg`, `opus`, `m4a`, `wav`) plays with `vid=no` and displays a centered cover-art card with ID3/Vorbis title and artist metadata.
  - **Low-VRAM defaults**: Defaults to `hwdec=no` and `fbo-format=rgba8` to avoid ~400 to 700 MiB NVIDIA CUDA/NVDEC context overhead (overridable in `~/.config/qimgv/mpv/mpv.conf` or `QIMGV_RS_DEBUG_HWDEC=auto`), and tears down mpv's GL context and handle on stop so leaving video returns VRAM to the ~19 MiB image baseline.
- **Live theming & compositor blur**: Watches `theme.conf` and `mpv/mpv.conf` via inotify (0 Hz idle wakeups) so wallpaper theme generators like `matugen` restyle open windows and mpv letterbox backgrounds live without restarting. Honors `backgroundOpacity` and `blurBackground` for Wayland/Hyprland translucent windows while keeping fullscreen opaque.
- **Complete viewer & file workflow**: Rotate, flip, crop mode, async resize, save/save-as with backup restore, quick copy/move overlays (`savedPaths`), Freedesktop trash, rename, URI + image clipboard copy/paste, print/PDF export, shuffle, slideshow, neighbor preloader, and wallpaper setting (`awww`, `hyprpaper`, Plasma, GNOME).

---

## Performance

Measured on an AMD Ryzen 7 7745HX (release build, thin LTO, synthetic 24 MP `6000x4000` RGBA8 image):

| Operation | Latency | Notes |
|---|---:|---|
| Scale `6000x4000 -> 1920x1280` (Level 0, Nearest) | **1.9 ms** | Direct copy path, zero intermediate buffer |
| Scale `6000x4000 -> 1920x1280` (Level 1, Smooth) | **15.5 ms** | Cache-resident row strips (~4 MiB scratch vs 150+ MiB) |
| Scale `6000x4000 -> 1920x1280` (Level 2, Linear/Area) | **12.9 ms** | Contiguous integer-summed `AreaRun` downscaling |
| Scale `6000x4000 -> 1920x1280` (Level 3, Cubic+Unsharp) | **30.0 ms** | Dedicated latest-wins worker with strip cancellation |
| Scale `6000x4000 -> 280x187` thumbnail | **3.4 ms** | Single-threaded inside thumbnail pool (no oversubscription) |
| Rotate 90° (`6000x4000`, 24 MP) | **9.7 ms** | 64x64 cache-tiled transpose + `rayon` |
| Vertical flip (`6000x4000`, 24 MP) | **7.8 ms** | Parallel whole-row `copy_from_slice` |
| Crop (`4000x3000` from 24 MP) | **3.7 ms** | Parallel row-slice copy |
| Natural sort (10,000 filenames) | **3.2 ms** | Zero-allocation strict-total-order comparator + `d_type` scan |
| Thumbnail cache write (`50x 280x280` PNG) | **21.0 ms** | `0.42 ms` per tile (`fdeflate` fast PNG + atomic rename) |
| Texture upload (`show_image` / animation loop) | **0 copies** | `glib::Bytes::from_owned(Arc<Vec<u8>>)`, cached animation frames |
| Idle main-thread wakeups | **0 Hz** | Event-driven inotify watchers and thumbnail delivery |
| Image-mode GPU VRAM (NVIDIA RTX 4070) | **~19 MiB** | Full `libmpv` + GL context teardown on leaving video |

---

## Architecture

Each subsystem lives in an isolated crate; lane crates depend only on `qimgv-core` and are composed in the binary crate:

| Crate | Responsibility |
|---|---|
| [`crates/qimgv-core`](crates/qimgv-core) | 69-action registry, zero-copy `DecodedImage` (`SharedRgba` + `has_alpha`), media extension lists, shared traits and errors |
| [`crates/qimgv-config`](crates/qimgv-config) | Qt 6 QSettings INI codec, typed settings/theme/state models, shortcut & `[Scripts]` parsers, byte-preserving atomic `[General]` writer |
| [`crates/qimgv-decode`](crates/qimgv-decode) | Single-pass still & animated decoders, EXIF orientation & metadata, strip-based scaler, cache-tiled edits, backup-safe saver, shared disk thumbnail cache |
| [`crates/qimgv-dirmodel`](crates/qimgv-dirmodel) | `d_type`-first directory scanner, zero-alloc natural comparator, sort modes, sibling directory traversal, shuffle `Randomizer` |
| [`crates/qimgv-video`](crates/qimgv-video) | `libmpv` OpenGL render API wrapper, `mpv.conf` precedence parser, low-VRAM defaults, clean `Drop` teardown |
| [`crates/qimgv-fileops`](crates/qimgv-fileops) | Copy/move with overwrite backup, rename, Freedesktop trash, file-manager reveal, wallpaper setters |
| [`crates/qimgv-rs`](crates/qimgv-rs) | GTK 4 application binary: fractional-scale `ImageCanvas`, Folder View & thumbnail panel, video/audio UI, live theme watcher, dialogs & overlays |

---

## Building & Installing

### System Dependencies

Requires Rust 1.80+ and development headers for GTK 4 (`>= 4.12`), `libmpv`, and `libheif` (plus `mpv` at runtime for video/audio thumbnail extraction).

**Arch Linux:**
```sh
sudo pacman -S gtk4 mpv libheif pkgconf clang
```

**Debian / Ubuntu:**
```sh
sudo apt install libgtk-4-dev libmpv-dev libheif-dev pkg-config mpv
```

**Fedora:**
```sh
sudo dnf install gtk4-devel mpv-libs-devel libheif-devel pkgconf-pkg-config mpv
```

### Build & Install

```sh
cargo build --release
install -Dm755 target/release/qimgv-rs ~/.local/bin/qimgv-rs
```

### Verify

```sh
cargo test
cargo clippy --all-targets -- -D warnings
```

---

## Usage

```sh
qimgv-rs [OPTIONS] [PATH]
```

| Flag | Description |
|---|---|
| `--config-dir DIR` | Read configuration from `DIR` instead of `~/.config/qimgv` |
| `--write-config` | Allow the Settings window to save changed `[General]` keys (writes a `.bak-qimgv-rs` backup first) |
| `--list-actions` | Print all 69 supported action names and exit |
| `--test-shortcut TOKEN` | Print the action bound to `TOKEN` (e.g. `Ctrl+Q`) in your config and exit |

### Environment Variables

| Variable | Effect |
|---|---|
| `QIMGV_RS_DEBUG=1` | Enable verbose action, navigation, and GL diagnostic logging on stderr |
| `QIMGV_RS_DEBUG_MPV=1` | Enable verbose `libmpv` terminal logging |
| `QIMGV_RS_DEBUG_HWDEC=auto` | Override the default `hwdec=no` (or set `hwdec=auto` in `~/.config/qimgv/mpv/mpv.conf`) |
| `QIMGV_RS_CACHE_DIR=PATH` | Override the on-disk thumbnail cache directory |
| `QIMGV_RS_APP_ID=ID` | Override the GTK application ID (useful for compositor window rules) |
| `QIMGV_RS_CAPTURE=PATH` | Render the canvas via GSK at the fractional surface scale to a PNG after 2.5 s |
| `QIMGV_RS_PRINT_TO=PATH` | Export print output directly to a PDF file without opening the dialog |

---

## Known Differences vs Upstream `qimgv`

- **Read-only config by default**: Switching back to C++ `qimgv` requires no migration; `savedState.conf` (window geometry, last volume) is read but not written back on exit, and Settings window changes apply on restart.
- **Crop & resize UI**: Crop mode supports drag selection, `Ctrl+A`, `Enter` / `Shift+Enter`, and `Esc`, but not draggable resize handles or the numeric crop side panel yet; the resize dialog supports pixel dimensions and aspect lock without presets/percent mode.
- **Video hardware decode default**: Uses `hwdec=no` by default to prevent multi-hundred-MiB NVIDIA CUDA/NVDEC VRAM spikes; put `hwdec=auto` or `hwdec=vaapi` in `~/.config/qimgv/mpv/mpv.conf` if you prefer hardware decoding.
- **Format edge cases**: Palette-indexed TIFFs are not decoded by `image` 0.25, and animated AVIF shows its first frame.

---

## License

GPL-3.0-only, matching upstream [qimgv](https://github.com/easymodo/qimgv). See [LICENSE](LICENSE).
