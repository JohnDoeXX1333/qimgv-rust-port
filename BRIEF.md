Goal: Produce two documents in /home/coder/work/qimgv-rust-port/: REVIEW.md, explaining how qimgv works today, and PLAN.md, a full plan for porting qimgv to Rust. The user reads both to decide whether and how to start the port.

Why: The user runs qimgv daily and wants a Rust version with the same behavior. No Rust port exists in the AUR as of 2026-11-08: qimgv-gtk is a C/C++ GTK3 rewrite and thumbgrid is a C++ Qt fork. So this plan starts from zero.

Context:
- No source checkout exists on this machine. Clone https://github.com/easymodo/qimgv into /home/coder/work/qimgv-rust-port/upstream and check out commit 3127a2d, which is the build the user has installed (qimgv-qt6-kde-git v1.0.3.alpha.r164.g3127a2d). Treat the clone as read-only.
- The installed build uses Qt6 with -DKDE_SUPPORT=ON and -DUSE_QT5=OFF. Runtime deps are qt6-base, qt6-imageformats, qt6-svg, qt6-5compat, mpv, exiv2 and opencv.
- The user's live config is /home/coder/.config/qimgv/qimgv.conf, plus theme.conf and savedState.conf in the same folder. These show the features the user actually relies on: video playback through mpv (mpvBinary=/usr/bin/mpv), blurBackground=true, a top thumbnail panel shown only in fullscreen, folder view, preloader, thumbnail cache with 4 threads, scalingFilter=3, smooth scrolling, crop, resize, rotate, flip, set wallpaper, trash, clipboard, a slideshow and the 68 bindings in [Controls], which cover 52 distinct actions. [Scripts] is empty.
- Desktop: CachyOS, Hyprland on Wayland, NVIDIA RTX 4070 laptop GPU, fractional scaling. The toolkit comparison has to weigh Wayland, fractional scaling and GPU rendering on this setup.
- qimgv is GPLv3, so a port that reuses its logic is GPLv3 as well.

Scope:
- in, REVIEW.md: architecture and module map with LOC per module (use tokei or cloc if installed, else wc). Cover the main data flows (open file, load, decode, cache, render, navigate), the threading model, image loaders and supported formats, preloader and cache, the thumbnailer and its disk cache (~/.cache/qimgv/thumbnails), video through mpv, the settings and shortcut systems, file operations, KDE-specific code, and the scripts feature. Every claim cites upstream/path:line.
- in, PLAN.md:
  - A Rust GUI toolkit comparison covering at least egui/eframe, iced, Slint, gtk4-rs/relm4 and cxx-qt, ending in one recommendation with the reasons.
  - A crate per subsystem: decoding (including JXL, AVIF, HEIF, RAW, animated GIF/WebP/APNG, SVG), EXIF, mpv embedding, scaling filters (replacing OpenCV), trash, clipboard, wallpaper and config parsing.
  - A parity matrix listing every action name in the user's [Controls] shortcuts, plus each feature enabled in qimgv.conf, mapped to a milestone.
  - Milestones in order, each with its inputs, deliverable, acceptance check and stop condition. The first milestone is a minimal viewer that opens one image and moves to the next.
  - Config compatibility. Default: the port reads the existing qimgv.conf and its shortcuts so the user can switch without setting anything up again. Mark this as a reversible default.
  - Risks, a rough size estimate per milestone and the testing approach.
- out: writing any Rust code or scaffolding a cargo project. That comes after the user picks a toolkit. Also out: building qimgv from source, opening issues or posting anything upstream, and changing the installed package or ~/.config/qimgv.
- may write: /home/coder/work/qimgv-rust-port/ only. read-only: everything else, including ~/.config/qimgv.

Constraints: Library, crate and toolkit facts come from current sources, meaning docs.rs, crates.io, the project repos or context7, with each fact's version and check date given. Any capability you could not confirm is marked "unverified". Match the length of each document to what the task needs: cover the substance, but do not pad with filler sections, redundant summaries or boilerplate.

Acceptance:
- `ls /home/coder/work/qimgv-rust-port/{REVIEW,PLAN}.md` lists both files.
- `git -C /home/coder/work/qimgv-rust-port/upstream rev-parse --short HEAD` prints 3127a2d.
- Every action name in the [Controls] line of qimgv.conf appears in PLAN.md's parity matrix. Prove it with a script that extracts the action names and greps PLAN.md for each one. Paste its output, which must show zero missing.
- Every REVIEW.md section has at least one upstream/path:line citation that resolves to a real line.

Stops: Stop early only if the clone fails or commit 3127a2d no longer exists upstream. In that case, report the newest commit and do not substitute it silently. Everything else (toolkit lean, crate picks, milestone cuts) is decided with a reversible default and listed in the report. Status notes and recommendations go in the report, not in a stop.

Report (<= 25 lines): the paths to both documents; the toolkit recommendation in one line, with the runner-up; the milestone list, one line each; the top 3 risks; the defaults you chose; claims marked unverified; the parity-check output.

Time budget: 3600s.
