//! qimgv-rs: the M1 GTK4 viewer.
//!
//! Opens a file or a directory, draws one image through the GSK snapshot pipeline at
//! physical-pixel geometry, steps next and previous, and exits on Ctrl+Q or the window close
//! button. A small empty `GtkGLArea` stays in the corner: it proves the desktop GL context
//! and proc-address loading that the M5 video path needs.

mod canvas;
mod gl;
mod viewer;

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use gtk4 as gtk;
use gtk::gdk;
use gtk::gdk::prelude::*;
use gtk::glib;
use gtk::prelude::*;

use canvas::ImageCanvas;
use viewer::{FitMode, ViewerState};

const WINDOW_WIDTH: i32 = 800;
const WINDOW_HEIGHT: i32 = 600;
const GL_PROBE_SIZE: i32 = 8;

const USAGE: &str = "\
qimgv-rs - minimal GTK4 image viewer

Usage: qimgv-rs [PATH]

PATH is an image file or a directory. With a directory the first image is opened.

Keys: Right/WheelDown next, Left/WheelUp previous, 1 fit window, 3 pixels 1:1, Ctrl+Q exit.
";

const CSS: &str = r#"
window { background-color: #1c1c1e; }
label.status {
    color: #f2f2f2;
    background-color: rgba(0, 0, 0, 0.72);
    padding: 8px 12px;
    border-radius: 6px;
    font-size: 14px;
}
"#;

fn main() -> glib::ExitCode {
    let path = match parse_args() {
        Ok(path) => path,
        Err(message) => {
            eprintln!("{message}");
            return glib::ExitCode::FAILURE;
        }
    };
    prefer_desktop_gl();
    let app = gtk::Application::builder()
        .application_id("io.github.qimgv_rs.QimgvRs")
        .build();
    app.connect_activate(move |app| build_window(app, path.clone()));
    app.run_with_args::<&str>(&[])
}

/// On NVIDIA EGL, GDK prepares the display's shared GL context as GLES first, after which a
/// GLArea cannot get a desktop GL context (`GLArea::set_allowed_apis` does not help, and
/// `gdk_display_prepare_gl` takes no API argument). `GDK_DEBUG=gl-prefer-gl` makes GSK and
/// the GLArea share desktop GL. Must run before GTK initializes, while the process is still
/// single-threaded. Reversible default: remove this call to return to GDK's own choice.
fn prefer_desktop_gl() {
    const FLAG: &str = "gl-prefer-gl";
    let value = match std::env::var("GDK_DEBUG") {
        Ok(existing) if existing.split([',', ':', ' ']).any(|flag| flag == FLAG) => return,
        Ok(existing) if !existing.is_empty() => format!("{existing},{FLAG}"),
        _ => FLAG.to_owned(),
    };
    std::env::set_var("GDK_DEBUG", value);
}

fn parse_args() -> Result<Option<PathBuf>, String> {
    let mut positional = Vec::new();
    for argument in std::env::args().skip(1) {
        match argument.as_str() {
            "-h" | "--help" => {
                print!("{USAGE}");
                std::process::exit(0);
            }
            value if value.starts_with('-') => {
                return Err(format!("unknown option: {value}\n\n{USAGE}"));
            }
            value => positional.push(PathBuf::from(value)),
        }
    }
    if positional.len() > 1 {
        return Err(format!("expected at most one path\n\n{USAGE}"));
    }
    Ok(positional.pop())
}

fn build_window(app: &gtk::Application, path: Option<PathBuf>) {
    install_css();

    let window = gtk::ApplicationWindow::builder()
        .application(app)
        .title("qimgv-rs")
        .default_width(WINDOW_WIDTH)
        .default_height(WINDOW_HEIGHT)
        .build();

    let canvas = ImageCanvas::new();

    // Empty GL probe: the R1 gate and the M5 video seam. Kept out of the image path because
    // GLArea framebuffers use the integer surface scale and would resample at 1.6.
    let probe = gtk::GLArea::new();
    probe.set_required_version(3, 3);
    // GDK probes GLES before desktop GL on this session; with the GSK GLES context already
    // current, GLArea context creation then fails. Ask for desktop GL explicitly.
    probe.set_allowed_apis(gdk::GLAPI::GL);
    probe.set_has_depth_buffer(false);
    probe.set_size_request(GL_PROBE_SIZE, GL_PROBE_SIZE);
    probe.set_halign(gtk::Align::End);
    probe.set_valign(gtk::Align::End);
    probe.set_focusable(false);

    let status = gtk::Label::new(None);
    status.add_css_class("status");
    status.set_halign(gtk::Align::Center);
    status.set_valign(gtk::Align::Center);
    status.set_wrap(true);
    status.set_visible(false);

    let overlay = gtk::Overlay::new();
    overlay.set_child(Some(&canvas));
    overlay.add_overlay(&probe);
    overlay.add_overlay(&status);
    window.set_child(Some(&overlay));

    let state = Rc::new(RefCell::new(ViewerState::new()));

    if let Some(path) = path.as_deref() {
        let opened = state.borrow_mut().open(path);
        match opened {
            Ok(()) => load_current(&state, &canvas, &status, &window),
            Err(error) => show_status(&status, &error),
        }
    } else {
        show_status(&status, "No image open. Pass a file or directory path.");
    }

    install_gl_probe(&probe);
    install_keyboard(&window, &state, &canvas, &status);
    install_scroll(&window, &state, &canvas, &status);

    let focus_canvas = canvas.clone();
    window.connect_map(move |window| {
        focus_canvas.grab_focus();
        if let Some(surface) = window.surface() {
            eprintln!(
                "surface scale {}, integer scale factor {}",
                surface.scale(),
                surface.scale_factor()
            );
            let canvas = focus_canvas.clone();
            surface.connect_scale_notify(move |surface| {
                eprintln!("surface scale changed to {}", surface.scale());
                canvas.queue_draw();
            });
        }
    });

    window.present();
}

fn install_gl_probe(area: &gtk::GLArea) {
    let renderer: Rc<RefCell<Option<gl::Renderer>>> = Rc::new(RefCell::new(None));
    area.connect_realize(|area| {
        eprintln!("GL probe realized, error={:?}", area.error());
    });
    area.connect_render(move |area, _context| {
        let mut slot = renderer.borrow_mut();
        if slot.is_none() {
            match gl::Renderer::new() {
                Ok(created) => {
                    eprintln!(
                        "R1 GLArea: allocated {}x{} logical, {}, {}",
                        area.width(),
                        area.height(),
                        created.diagnostics(),
                        format_framebuffer(&created)
                    );
                    *slot = Some(created);
                }
                Err(error) => {
                    eprintln!("R1 GLArea FAILED: {error}");
                    return glib::Propagation::Stop;
                }
            }
        }
        let Some(renderer) = slot.as_mut() else {
            return glib::Propagation::Stop;
        };
        let (width, height) = renderer.framebuffer_size();
        renderer.draw(width.max(1), height.max(1));
        glib::Propagation::Stop
    });
}

fn format_framebuffer(renderer: &gl::Renderer) -> String {
    let (width, height) = renderer.framebuffer_size();
    format!("framebuffer {width}x{height}")
}

fn install_keyboard(
    window: &gtk::ApplicationWindow,
    state: &Rc<RefCell<ViewerState>>,
    canvas: &ImageCanvas,
    status: &gtk::Label,
) {
    let controller = gtk::EventControllerKey::new();
    let state = state.clone();
    let canvas = canvas.clone();
    let status = status.clone();
    let window_clone = window.clone();
    controller.connect_key_pressed(move |_, key, _keycode, modifiers| {
        let control = modifiers.contains(gdk::ModifierType::CONTROL_MASK);
        if control && matches!(key, gdk::Key::q | gdk::Key::Q | gdk::Key::w | gdk::Key::W) {
            window_clone.close();
            return glib::Propagation::Stop;
        }
        match key {
            gdk::Key::Right => {
                step_and_refresh(&state, &canvas, &status, &window_clone, true);
                glib::Propagation::Stop
            }
            gdk::Key::Left => {
                step_and_refresh(&state, &canvas, &status, &window_clone, false);
                glib::Propagation::Stop
            }
            gdk::Key::_1 => {
                set_fit(&canvas, FitMode::Fit);
                glib::Propagation::Stop
            }
            gdk::Key::_3 => {
                set_fit(&canvas, FitMode::Normal);
                glib::Propagation::Stop
            }
            _ => glib::Propagation::Proceed,
        }
    });
    window.add_controller(controller);
}

fn install_scroll(
    window: &gtk::ApplicationWindow,
    state: &Rc<RefCell<ViewerState>>,
    canvas: &ImageCanvas,
    status: &gtk::Label,
) {
    let controller = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
    let state = state.clone();
    let canvas = canvas.clone();
    let status = status.clone();
    let window_clone = window.clone();
    controller.connect_scroll(move |_, _dx, dy| {
        if dy > 0.0 {
            step_and_refresh(&state, &canvas, &status, &window_clone, true);
            glib::Propagation::Stop
        } else if dy < 0.0 {
            step_and_refresh(&state, &canvas, &status, &window_clone, false);
            glib::Propagation::Stop
        } else {
            glib::Propagation::Proceed
        }
    });
    window.add_controller(controller);
}

fn step_and_refresh(
    state: &Rc<RefCell<ViewerState>>,
    canvas: &ImageCanvas,
    status: &gtk::Label,
    window: &gtk::ApplicationWindow,
    forward: bool,
) {
    if !state.borrow_mut().step(forward) {
        return;
    }
    load_current(state, canvas, status, window);
}

fn load_current(
    state: &Rc<RefCell<ViewerState>>,
    canvas: &ImageCanvas,
    status: &gtk::Label,
    window: &gtk::ApplicationWindow,
) {
    let result = state.borrow_mut().reload_current();
    match result {
        Ok(image) => {
            canvas.set_texture(Some(texture_from(&image)));
            status.set_visible(false);
            let title = state
                .borrow()
                .current_name()
                .map(|name| format!("{name} - qimgv-rs"));
            if let Some(title) = title {
                window.set_title(Some(&title));
            }
        }
        Err(error) => show_status(status, &error),
    }
}

fn texture_from(image: &qimgv_core::DecodedImage) -> gdk::Texture {
    let bytes = glib::Bytes::from_owned(image.rgba().to_vec());
    let stride = image.width() as usize * 4;
    gdk::MemoryTexture::new(
        image.width() as i32,
        image.height() as i32,
        gdk::MemoryFormat::R8g8b8a8,
        &bytes,
        stride,
    )
    .upcast()
}

fn set_fit(canvas: &ImageCanvas, fit: FitMode) {
    canvas.set_fit_mode(fit);
    eprintln!("fit mode: {}", fit.name());
}

fn show_status(status: &gtk::Label, message: &str) {
    eprintln!("{message}");
    status.set_text(message);
    status.set_visible(true);
}

fn install_css() {
    let Some(display) = gdk::Display::default() else {
        return;
    };
    let provider = gtk::CssProvider::new();
    provider.load_from_string(CSS);
    gtk::style_context_add_provider_for_display(
        &display,
        &provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
}
