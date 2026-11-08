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

## Planned documents

`PLAN.md` and `REVIEW.md` live in the planning checkout, not in this repository.
