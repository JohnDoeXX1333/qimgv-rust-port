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

## M1 controls

Hardcoded until the config layer lands in M2, using the bindings of the live qimgv config:

| Key | Action |
|---|---|
| Right, WheelDown | `nextImage` |
| Left, WheelUp | `prevImage` |
| 1 | `fitWindow` |
| 3 | `fitNormal` (1:1 physical pixels) |
| Ctrl+Q, Ctrl+W | `exit` |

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

## Planned documents

`PLAN.md` and `REVIEW.md` live in the planning checkout, not in this repository.
