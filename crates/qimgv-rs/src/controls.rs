//! GTK event glue: turns key, wheel and mouse events into upstream shortcut tokens, looks
//! them up in the user's shortcut registry and runs the bound action.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4 as gtk;
use gtk::gdk;
use gtk::glib;
use gtk::prelude::*;

use qimgv_config::input::{key_token, mouse_token, wheel_token};
use qimgv_config::{Binding, ClickKind, Modifiers, Shortcuts};
use qimgv_core::Action;

use crate::canvas::ImageCanvas;
use crate::viewer::{FitMode, ViewerState};

/// The widgets and state an action can touch.
pub struct Ui {
    pub window: gtk::ApplicationWindow,
    pub canvas: ImageCanvas,
    pub status: gtk::Label,
    pub state: Rc<RefCell<ViewerState>>,
    pub shortcuts: Shortcuts,
}

pub fn install(ui: &Rc<Ui>) {
    // Capture phase: GTK's own key bindings (focus moves on Space, Enter, arrows) must not
    // see a key before the shortcut registry does.
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    let key_ui = ui.clone();
    keys.connect_key_pressed(move |_, keyval, keycode, state| {
        let token = key_token(keycode, keyval.to_unicode(), modifiers(state));
        propagation(token.is_some_and(|token| dispatch(&key_ui, &token)))
    });
    ui.window.add_controller(keys);

    let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::BOTH_AXES);
    let scroll_ui = ui.clone();
    scroll.connect_scroll(move |controller, dx, dy| {
        let state = controller.current_event_state();
        let token = wheel_token(dx, dy, modifiers(state));
        propagation(token.is_some_and(|token| dispatch(&scroll_ui, &token)))
    });
    ui.window.add_controller(scroll);

    let click = gtk::GestureClick::new();
    click.set_button(0);
    let press_ui = ui.clone();
    click.connect_pressed(move |gesture, n_press, _, _| {
        let kind = if n_press == 2 { ClickKind::DoubleClick } else { ClickKind::Press };
        let token = mouse_token(gesture.current_button(), kind, modifiers(gesture.current_event_state()));
        if token.is_some_and(|token| dispatch(&press_ui, &token)) {
            gesture.set_state(gtk::EventSequenceState::Claimed);
        }
    });
    let release_ui = ui.clone();
    click.connect_released(move |gesture, _, _, _| {
        let token = mouse_token(
            gesture.current_button(),
            ClickKind::Release,
            modifiers(gesture.current_event_state()),
        );
        if let Some(token) = token {
            dispatch(&release_ui, &token);
        }
    });
    ui.window.add_controller(click);
}

/// Keeps only Ctrl, Alt and Shift; NumLock, CapsLock and Super bits would break upstream's
/// "Shift only" comparison.
fn modifiers(state: gdk::ModifierType) -> Modifiers {
    Modifiers {
        ctrl: state.contains(gdk::ModifierType::CONTROL_MASK),
        alt: state.contains(gdk::ModifierType::ALT_MASK),
        shift: state.contains(gdk::ModifierType::SHIFT_MASK),
    }
}

fn propagation(handled: bool) -> glib::Propagation {
    if handled {
        glib::Propagation::Stop
    } else {
        glib::Propagation::Proceed
    }
}

/// Runs the binding for `token`. Returns whether the token was bound.
fn dispatch(ui: &Ui, token: &str) -> bool {
    let Some(binding) = ui.shortcuts.get(token).cloned() else {
        return false;
    };
    eprintln!("action {} <- {token}", binding.name());
    match binding {
        Binding::Action(action) => run(ui, action),
        Binding::Script(name) => eprintln!("script {name}: scripts land in M8"),
    }
    true
}

fn run(ui: &Ui, action: Action) {
    match action {
        Action::NextImage => crate::step_and_refresh(ui, true),
        Action::PrevImage => crate::step_and_refresh(ui, false),
        Action::FitWindow => crate::set_fit(&ui.canvas, FitMode::Fit),
        Action::FitNormal => crate::set_fit(&ui.canvas, FitMode::Normal),
        Action::ToggleFitMode => {
            let next = match ui.canvas.fit_mode() {
                FitMode::Fit => FitMode::Normal,
                FitMode::Normal => FitMode::Fit,
            };
            crate::set_fit(&ui.canvas, next);
        }
        Action::ToggleFullscreen => {
            if ui.window.is_fullscreen() {
                ui.window.unfullscreen();
            } else {
                ui.window.fullscreen();
            }
        }
        Action::CloseFullScreenOrExit => {
            if ui.window.is_fullscreen() {
                ui.window.unfullscreen();
            } else {
                ui.window.close();
            }
        }
        Action::Exit => ui.window.close(),
        other => eprintln!("action {}: not implemented yet", other.as_str()),
    }
}
