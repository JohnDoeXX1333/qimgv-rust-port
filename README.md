# qimgv, Rust port

A behavior-compatible Rust port of [qimgv](https://github.com/easymodo/qimgv), targeting GTK 4
through `gtk4-rs` 0.11.x. GPL-3.0-only, matching upstream.

Milestone M1 is a Cargo workspace plus a viewer that opens one JPEG or PNG, applies EXIF
orientation, fits it to the window, and steps next and previous in the directory.

## Workspace layout and lane boundaries

Later milestones run as parallel lanes. Each lane owns its crate and does not edit another
lane's crate; shared contracts live in `qimgv-core` and change only with agreement from every
lane that consumes them.

| Crate | Lane | Contents |
|---|---|---|
| `crates/qimgv-core` | shared, all lanes | `Action` registry (69 upstream names), decoded image type, decoder and directory traits, error types |
| `crates/qimgv-config` | A | QSettings codec, typed settings, shortcut registry (M2) |
| `crates/qimgv-decode` | B | Static decode, EXIF orientation, allocation limit, extended formats (M1, M7) |
| `crates/qimgv-dirmodel` | C | Directory scan, sorting, index navigation, watching, thumbnails (M1, M4) |
| `crates/qimgv-video` | D | libmpv render API playback (M5) |
| `crates/qimgv-fileops` | E | Trash, clipboard, rename, wallpaper (M6) |
| `crates/qimgv-rs` | integration | The `qimgv-rs` binary and GTK widgets; composes the lane crates |

Rule of thumb: a lane may depend on `qimgv-core`; it must not depend on another lane's crate.
The binary crate is the only place where lanes meet, and it is edited by whoever integrates the
current milestone.

## Config and shortcuts (M2)

The viewer reads the existing qimgv config: `~/.config/qimgv/qimgv.conf`, `savedState.conf`
and `theme.conf` (or `--config-dir DIR`). Reversible default: the files are only read,
never written; switching back to qimgv needs no migration.

- `qimgv-config::ini` is a read-only port of Qt 6.10's QSettings INI reader (quoting,
  escapes, comma lists, `@Rect`, `@@`, `%XX` keys, `;` comments).
- `Settings`, `SavedState` and `Theme` carry upstream's defaults and clamps from
  `settings.cpp`.
- `[Controls] shortcuts` is parsed as upstream does: `eq` means `=`, the last duplicate key
  wins, unknown actions and missing `s:` scripts are dropped, an empty list falls back to
  upstream's 69 default bindings. Upstream's version-upgrade remapping is not ported; it only runs
  when `lastVer*` is older than the build, and it writes the config.
- Key events are translated with upstream's Linux scancode table (GTK4 on Wayland reports
  the same xkb keycodes), modifiers in `Alt+Ctrl+Shift+` order, and Shift plus a printable
  non-letter producing the typed character (`Shift+=` is `+`).

Actions implemented so far: `nextImage`, `prevImage`, `fitWindow`, `fitNormal`,
`toggleFitMode`, `toggleFullscreen`, `closeFullScreenOrExit`, `exit`. Every other bound
action logs `action NAME: not implemented yet`.

Test interface: `qimgv-rs --list-actions`, `qimgv-rs --test-shortcut TOKEN`.

## Build

```sh
cargo build
cargo test
cargo clippy --all-targets
```

The viewer needs a Wayland or X11 session with a GL context. The M1 acceptance run uses the
session's Hyprland output at scale 1.6 and a `grim` screenshot.

## Rendering decisions (reversible defaults)

- Desktop GL. On NVIDIA EGL, GDK prepares the shared GL context as GLES, after which a
  `GtkGLArea` cannot create a desktop GL context ("Unable to create a GL context");
  `GLArea::set_allowed_apis(GL)` alone does not fix it. `main` therefore appends
  `gl-prefer-gl` to `GDK_DEBUG` before GTK starts (`prefer_desktop_gl`). Remove that call to
  return to GDK's own choice.
- Images are drawn as a `GdkTexture` through the widget snapshot, not through `GtkGLArea`.
  The canvas reads the fractional surface scale (`GdkSurface::scale`), snaps the image origin
  to the surface pixel grid and draws in physical units, so `fitNormal` is 1:1.
- `GtkGLArea` is kept only for video (M5). Its framebuffer uses the integer scale (2) and is
  resampled to 1.6 by GTK; this is a known deviation for the video path.

## M1 acceptance results (2026-11-08, Hyprland 0.56.2, scale 1.6, RTX 4070, GTK 4.24.1)

| Check | Result |
|---|---|
| GL probe | `GL_VERSION="4.6.0 NVIDIA 615.71.09"`, bound framebuffer 1, EGL and GLX proc-address loaders resolve |
| 10x10 patch at `fitNormal`, `grim -o eDP-1` | 100 exact magenta pixels, bbox 10x10, no blended pixels |
| 24 MP JPEG (6000x4000), release, 3 runs | first frame already contains the image; exec to first frame about 700 ms (decode about 330 ms, configure to first buffer 322 to 344 ms) |
| Right/Left over 5 fixtures | steps in order; corrupt JPEG shows the decoder error, keeps the previous image, process stays alive |
| Ctrl+Q, window close | process exits with status 0 |

Known gap: the full-resolution texture upload makes first paint of large images slow. Viewport
pre-scaling (upstream's scaler) lands in M3.

## M2 acceptance results (2026-11-08)

| Check | Result |
|---|---|
| Unit tests on a snapshot of the live `[Controls]` line (72 bindings) | every binding, fed as a synthetic key, wheel or mouse event through the translator, dispatches the action named in the raw config text |
| Keycode probe, 16 keys injected with `hyprctl dispatch sendshortcut` | GTK keycodes equal upstream's X11 table (3=12, Right=114, F2=68, `=`=21, KP_Add=86, ...) |
| Live run, 60 key combinations injected into the app | 60 of 60 dispatched the action `--test-shortcut` reports for the live config; Esc exited |
| Config untouched | `strace` shows `qimgv.conf`, `savedState.conf`, `theme.conf` opened `O_RDONLY` only; sha256 and mtime unchanged |

Not verified live: physical keypresses (only synthetic `sendshortcut` input), mouse button and
wheel tokens (unit-tested; Hyprland has no click injection), the horizontal-wheel sign.

## Viewer (M3)

- Scaling filters (`qimgv-decode::scale`) reproduce `ImageLib::scaled` for `scalingFilter`
  0 to 4. Goldens come from `tests/fixtures/scale/gen_goldens.py` (cv2 4.13) and
  `gen_qt_goldens.cpp` (Qt 6.12).
- The zoom model (`view.rs`) ports `ImageViewerV2`: fit window, width, 1:1 and stretch,
  `expandImage`/`expandLimit`, unlocked min zoom, zoom steps and fixed levels, anchored
  zoom, centering, edge snapping, animated scrolling, trackpad and wheel routing.
- Edits: rotate, flip, crop mode, resize dialog, discard; save writes through upstream's
  backup protocol (`<path>_<md5(path)>`).
- Title, fullscreen info bar, EXIF overlay, zoom indicator, transparency grid, cursor
  autohiding, reload.

Test hook: `QIMGV_RS_CAPTURE=PATH` renders the canvas 2.5 s after start with the window's
GSK renderer at the fractional surface scale and saves a PNG. It works while the window
is on a workspace that is not shown.

Not ported yet: crop selection handles, moving the selection, the numeric crop panel,
resize presets and percent mode, the lock zoom and lock view actions.

## M3 acceptance results (2026-11-08)

| Check | Result |
|---|---|
| Filter goldens, 4:1 down, 0.75 down, 2:1 up | levels 0, 2, 3, 4 at least 60 dB PSNR (0 and cubic up exact); level 1 recorded deviation 41.4 dB at 0.75 |
| Zoom model unit tests (12) | fit, expand, width, stretch, steps, fixed levels, anchored zoom, snapping, min zoom, image rectangles |
| 24 MP live run | fit window 0.3753, zoom 1.2x and 0.8x steps, fit width 0.4192, toggle fit, expand to 2.0 on a 640x480 image |
| Pre-scale, 24 MP to 2252x1501, filter 3, two runs | 135 and 142 ms |
| Rotate, save, flip, discard | saved file rotated to 480x640, backup removed; flip plus discard leaves the file unchanged |
| Crop mode keys | X, Ctrl+A, Enter crops; Shift+Enter crops and saves; Esc leaves crop mode without exiting |
| Title format | `[ 1/2 ]  a.jpg  -  6000 x 4000  -  376.2 KiB`, `* ` prefix while edited |
| 1:1 at scale 1.6 after the view refactor, capture hook, two runs | 100 exact magenta pixels, bbox 10x10 |

Not verified live: drag gestures (pan, right-drag zoom, crop selection), the resize dialog,
overlay appearance.

## Directory, folder view and thumbnails (M4)

- `qimgv-dirmodel`: `sortingMode` (name, size, time, each descending), `sortFolders`,
  `showHiddenFiles`, `folderEndAction` (stop, loop, adjacent directory), next/previous
  directory, `Randomizer` for shuffle; the app adds the slideshow and a `notify` watcher.
- Async loading on the GIO pool with `usePreloader` (current plus neighbors resident).
- `qimgv-decode::thumbnail` shares `~/.cache/qimgv/thumbnails` with qimgv (same md5 keys
  and PNG text chunks; checked against 9 real qimgv thumbnails). `QIMGV_RS_CACHE_DIR`
  overrides the directory for tests.
- Folder view (`folderView`, Enter/Backspace) is a GTK `GridView`; the thumbnail panel is
  a `ListView` strip placed by `panelPosition`, shown per `panelEnabled` and
  `panelFullscreenOnly`. Models are attached only while a list is shown; thumbnails are
  requested for cells still mapped 40 ms after mapping.

## M4 acceptance results (2026-11-08)

| Check | Result |
|---|---|
| Sort modes, hidden files, loop, sibling dirs, randomizer | 13 dirmodel tests; live run in your size-ascending mode |
| Preloader resident set | always current plus next and previous (`resident: p2 p3 p4`) |
| Watcher | external add re-lists, deleting the current file moves on, rewrite reloads once |
| Thumbnails, 1000 JPEGs, folder view opened | 18 to 20 visible thumbnails requested; cold 48 to 56 ms, warm cache reuse confirmed |
| Cache format | keys and lastModified match a real qimgv cache; a qimgv-written file reads as a hit |
| Panel | absent windowed, shown at the top in fullscreen with names and sizes |

Measured limitation: GTK 4.24.1's `GridView` keeps up to about 2,049 cell widgets for a
10,000 item model (a `ListView` keeps 205), so cells are recycled but the pool is large.
Not measured: scrolling frame rate with 10,000 items.

GUI tests run on Hyprland workspace 8 placed on a temporary headless monitor (created and
removed per batch), because windows on hidden workspaces receive no frame callbacks and
never relayout.

## Video (M5)

`qimgv-video` wraps libmpv 2.5 through `libmpv2` 7.0.1's OpenGL render API, with
upstream's options (`vo=libmpv`, `hwdec=auto`, `loop-file=inf`). The app renders into a
`GtkGLArea` that covers the canvas while a video is current; the player and render
context are created on the first render with the GL context current, and the file is
loaded only after that (mpv opens its video output at load time and does not retry).
`LC_NUMERIC` is set to `C` before mpv starts, as libmpv requires.

Actions: `pauseVideo`, `seekVideoForward/Backward` (10 s), `frameStep/Back`,
`volumeUp/Down` (5), `toggleMute`; a single left click toggles pause. Playback starts
unmuted per `playVideoSounds` at `savedState.conf` `volume`; volume changes last for the
session only (the config is read-only). Video thumbnails use `mpvBinary --start=30%
--frames=1`, labelled ` [v]`, as upstream does. Debug switches: `QIMGV_RS_DEBUG_MPV=1`
(mpv log), `QIMGV_RS_DEBUG_HWDEC=<mode>`.

M5 results (2026-11-08, headless test monitor): NVDEC hardware decoding, 158 frames
rendered in about 3 s of a 6 s clip, frames change over time and show the test pattern
upright; seek, frame step, volume (47 to 42 to 47 from the saved 47) and switching between
video and image work; the folder view shows a frame thumbnail for the clip.
Not ported: the video controls seek bar (a status line shows state and time instead).

## File operations (M6)

`qimgv-fileops` ports `FileOperations`: copy and move with upstream's checks (same
directory, missing source or destination, unwritable destination, existing file or
directory) and backup-on-overwrite (`<dest>_<md5>`, restored on failure), timestamps
kept; rename that never overwrites; permanent removal; Freedesktop trash (`trash` 5.3).

Actions: `copyFile`/`moveFile` open an overlay listing `savedPaths` (1 to 9, 0 browses),
an existing destination asks before replacing; `moveToTrash` and `removeFile` ask per
`confirmTrash`/`confirmDelete`; `renameFile` selects the base name; `copyFileClipboard`
offers the file as `text/uri-list`, GNOME and KDE copy formats and the image;
`copyPathClipboard`; `pasteFile` opens a pasted file URI or path, or a pasted image;
`showInDirectory` (Dolphin or Nautilus `--select`, else `xdg-open`); `setWallpaper` uses
awww, then hyprpaper on Hyprland, Plasma or GNOME otherwise (upstream supports only the
last two; reversible default from PLAN.md).

M6 results (2026-11-08, scratch config with `savedPaths` in /tmp, external programs
replaced by logging stand-ins): copy and move to saved paths, trash (to the /tmp trash),
permanent delete, rename keeping the extension, path and file clipboard contents (checked
with `wl-paste`), `awww img <file>` and `dolphin --select <file>` invoked. Not verified
live: paste (Wayland gives clipboard contents only to the focused window; tests run
unfocused), confirmation dialogs (`confirmTrash`/`confirmDelete` were off in the test).

Test hook: `QIMGV_RS_APP_ID` changes the application id, so a compositor rule can route
every test window, dialogs included, to the test workspace.

## Formats and animation (M7)

`qimgv-decode::formats` sniffs file contents first, the extension second:

| Format | Decoder |
|---|---|
| JPEG, PNG, GIF, WebP, BMP, TIFF, ICO, TGA, PNM, QOI | `image` 0.25.10 (orientation from EXIF) |
| JPEG XL | `jxl-oxide` 0.12.6 |
| AVIF, HEIC, HEIF | `libheif-rs` 3.0.0 on libheif 1.23.6 (applies container rotation and mirroring) |
| SVG, SVGZ | `resvg` 0.49, rasterized with the longest side at 2048 px or more |
| Camera RAW | `rawler` 0.8 default develop pipeline |

Animated GIF, WebP, APNG and JPEG XL decode to frames with delays and loop; animated JPEG
XL is refused unless `jxlAnimation` is set, as upstream does. `pauseVideo`, `frameStep` and
`frameStepBack` drive animations when no video plays; animated images are not pre-scaled
and use `smoothAnimatedImages` filtering; edits are refused on them. `memoryAllocationLimit`
counts every frame.

M7 results (2026-11-08): a generated corpus (`tests/fixtures/formats/gen.sh`) of 11 still
formats decodes to the expected size and color; GIF, WebP, APNG and JPEG XL animations
give three red/green/blue frames at 100 ms; malformed HEIF and an oversized SVG return
errors. Live on the test monitor the GIF cycles colors, frame step pauses on frame 2 and
steps back to frame 1, and AVIF, HEIC, JXL and SVG files open. Gaps: palette TIFFs are not
decoded by `image`; animated AVIF shows its first frame; RAW is untested (no sample files
on this machine); zero-delay frames play at 100 ms.

## App UI (M8)

- Theme: `theme.conf` colors drive the stylesheet when `useSystemColorScheme` is off
  (installed above the user CSS level, as qimgv ignores system colors then).
- Context menu (`contextMenu`): upstream's entries with the user's shortcut beside each,
  drawn inside the window; scripts appear as "Open with" entries.
- `open`: file chooser. `print`: GTK print dialog (printers and PDF), image fitted to the
  page; `QIMGV_RS_PRINT_TO=<pdf>` exports for tests.
- `openSettings`: the common `[General]` keys on upstream's pages plus the shortcut list.
  Saving needs `--write-config` and writes changed keys only, after a backup
  (`qimgv.conf.bak-qimgv-rs`), atomically, and only if qimgv did not change the file since
  it was read. Changes apply on the next start.
- Scripts: `[Scripts]` `@Variant(Script)` blobs decode (checked against a Qt 6.12 written
  file); `s:<name>` runs the command with `%file%` replaced.
- The remaining registry actions: `scrollLeft/Right`, `documentView`, `toggleFolderView`,
  `sortByName/Size/Time`, `goUp`, `toggleScalingFilter`, `lockZoom`, `lockView`.

## Parity status (2026-11-08)

All 69 upstream actions are handled; the dispatcher has no fallback arm, so an unhandled
action is a compile error. All 54 actions bound in the live `qimgv.conf` are covered.

Known gaps against qimgv: settings apply on restart (qimgv applies most live), volume and
other state changes are not written back to `savedState.conf`, crop handles and the crop
panel, resize presets, palette TIFF, animated AVIF, RAW untested, video seek bar, paste
untested live (needs window focus), Qt's smooth scaler (level 1) approximated, GTK GridView
keeps up to about 2,000 cells for very large folders.

## Planned documents

`PLAN.md` and `REVIEW.md` live in the planning checkout, not in this repository.
