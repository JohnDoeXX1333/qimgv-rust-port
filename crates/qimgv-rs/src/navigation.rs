//! File and directory navigation, shuffle, slideshow and event-driven directory watching:
//! `Core::nextImage`, `prevImage`, `jumpToFirst/Last`, `nextDirectory`, `prevDirectory`,
//! `toggleShuffle`, `toggleSlideshow`, `nextImageSlideshow` (`upstream/qimgv/core.cpp:
//! 267-305,1299-1450`) and `DirectoryManager`'s watcher (0 Hz idle wakeups).

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gtk4 as gtk;
use gtk::glib;

use notify::{EventKind, RecursiveMode, Watcher};
use qimgv_dirmodel::Randomizer;

use crate::controls::Ui;

/// Short coalesce window after an inotify event burst before refreshing the directory model.
const WATCH_DEBOUNCE: Duration = Duration::from_millis(80);

static NEXT_DIR_WATCH_ID: AtomicU64 = AtomicU64::new(1);

thread_local! {
    static DIR_WATCH_UIS: RefCell<HashMap<u64, Weak<Ui>>> = RefCell::default();
}

pub fn unregister_watcher(id: u64) {
    if id != 0 {
        DIR_WATCH_UIS.with(|m| {
            m.borrow_mut().remove(&id);
        });
    }
}

fn stop_slideshow(ui: &Ui) {
    if let Some(id) = ui.slideshow.take() {
        id.remove();
        crate::info::update(ui);
    }
}

/// `nextImage` / `prevImage`: shuffle order, or a step that obeys `folderEndAction`
/// (0 stop with a message, 1 loop, 2 adjacent directory).
pub fn step(ui: &Rc<Ui>, forward: bool) {
    stop_slideshow(ui);
    let empty = ui.state.borrow().model.as_ref().map_or(true, |m| m.is_empty());
    if empty && ui.folder_end_action != 2 {
        return;
    }
    let shuffled = {
        let mut state = ui.state.borrow_mut();
        let next = state
            .randomizer
            .as_mut()
            .and_then(|r| if forward { r.next_index() } else { r.prev_index() });
        match (next, state.model.as_mut()) {
            (Some(index), Some(model)) => Some(model.select_index(index)),
            _ => None,
        }
    };
    if shuffled == Some(true) {
        crate::load_current(ui);
        return;
    }
    let moved = {
        let mut state = ui.state.borrow_mut();
        let wrap = ui.folder_end_action == 1;
        state.model.as_mut().is_some_and(|m| m.step(forward, wrap))
    };
    if moved {
        crate::load_current(ui);
    } else if ui.folder_end_action == 2 {
        directory(ui, forward, !forward);
    } else {
        crate::edits::show_message(ui, if forward { "End of directory" } else { "Start of directory" });
    }
}

pub fn jump(ui: &Rc<Ui>, last: bool) {
    stop_slideshow(ui);
    let selected = {
        let mut state = ui.state.borrow_mut();
        state.model.as_mut().is_some_and(|m| {
            let len = m.len();
            len > 0 && m.select_index(if last { len - 1 } else { 0 })
        })
    };
    if selected {
        crate::load_current(ui);
        crate::edits::show_message(ui, if last { "End of directory" } else { "Start of directory" });
    }
}

/// `nextDirectory` / `prevDirectory(selectLast)`.
pub fn directory(ui: &Rc<Ui>, forward: bool, select_last: bool) {
    stop_slideshow(ui);
    let target = ui
        .state
        .borrow()
        .model
        .as_ref()
        .and_then(|m| m.sibling_directory(forward));
    let Some(target) = target else {
        crate::edits::show_message(ui, if forward { "End of directory" } else { "Start of directory" });
        return;
    };
    let opened = ui.state.borrow_mut().open(&target);
    if let Err(error) = opened {
        crate::show_status(&ui.status, &error);
        return;
    }
    if select_last {
        let mut state = ui.state.borrow_mut();
        if let Some(model) = state.model.as_mut() {
            let len = model.len();
            if len > 0 {
                model.select_index(len - 1);
            }
        }
    }
    reset_shuffle(ui);
    ui.thumbs.clear();
    crate::sync_paths(ui);
    watch(ui);
    let name = target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    if ui.state.borrow().model.as_ref().is_some_and(|m| !m.is_empty()) {
        crate::edits::show_message(ui, &name);
        crate::load_current(ui);
    } else {
        crate::clear_viewer(ui, Some(&format!("{name}: contains no supported images")));
    }
}

pub(crate) fn reset_shuffle(ui: &Ui) {
    let mut state = ui.state.borrow_mut();
    if state.randomizer.is_some() {
        let (len, index) = state.model.as_ref().map_or((0, 0), |m| (m.len(), m.index().unwrap_or(0)));
        let mut r = Randomizer::new(len, seed());
        r.set_current(index);
        state.randomizer = Some(r);
    }
}

fn seed() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(1, |d| d.as_nanos() as u64)
}

pub fn toggle_shuffle(ui: &Ui) {
    let on = {
        let mut state = ui.state.borrow_mut();
        if state.randomizer.take().is_some() {
            false
        } else {
            let (len, index) = state.model.as_ref().map_or((0, 0), |m| (m.len(), m.index().unwrap_or(0)));
            let mut r = Randomizer::new(len, seed());
            r.set_current(index);
            state.randomizer = Some(r);
            true
        }
    };
    crate::edits::show_message(ui, if on { "Shuffle mode: ON" } else { "Shuffle mode: OFF" });
    crate::info::update(ui);
}

pub fn toggle_slideshow(ui: &Rc<Ui>) {
    if ui.slideshow.borrow().is_some() {
        stop_slideshow(ui);
        crate::edits::show_message(ui, "Slideshow: OFF");
        return;
    }
    let weak = Rc::downgrade(ui);
    let interval = Duration::from_millis(u64::try_from(ui.slideshow_interval_ms).unwrap_or(3000));
    let id = glib::timeout_add_local(interval, move || {
        let Some(ui) = weak.upgrade() else {
            return glib::ControlFlow::Break;
        };
        if slideshow_next(&ui) {
            glib::ControlFlow::Continue
        } else {
            ui.slideshow.take();
            crate::info::update(&ui);
            glib::ControlFlow::Break
        }
    });
    *ui.slideshow.borrow_mut() = Some(id);
    crate::edits::show_message(ui, "Slideshow: ON");
    crate::info::update(ui);
}

/// `nextImageSlideshow`. Returns whether the slideshow continues.
fn slideshow_next(ui: &Rc<Ui>) -> bool {
    let advanced = {
        let mut state = ui.state.borrow_mut();
        let next = state.randomizer.as_mut().and_then(Randomizer::next_index);
        match (next, state.model.as_mut()) {
            (Some(index), Some(model)) => model.select_index(index),
            (None, Some(model)) => model.step(true, ui.loop_slideshow),
            _ => false,
        }
    };
    if !advanced {
        crate::edits::show_message(ui, "End of directory.");
        return false;
    }
    crate::load_current(ui);
    true
}

pub fn slideshow_active(ui: &Ui) -> bool {
    ui.slideshow.borrow().is_some()
}

/// `sortByName` / `sortBySize` / `sortByTime`: pick that order, or reverse it when it is
/// already active (`Core::sortBy*`), keeping the current file selected.
pub fn toggle_sort(ui: &Rc<Ui>, ascending: i32) {
    let path = ui.state.borrow().current_path();
    {
        let mut state = ui.state.borrow_mut();
        let current = state.options.sorting_mode;
        state.options.sorting_mode = if current == ascending { ascending + 1 } else { ascending };
    }
    let reopened = match &path {
        Some(p) => ui.state.borrow_mut().open(p),
        None => return,
    };
    if let Err(error) = reopened {
        crate::show_status(&ui.status, &error);
        return;
    }
    reset_shuffle(ui);
    crate::sync_paths(ui);
    let names = ["Name", "Name (descending)", "Size", "Size (descending)", "Date", "Date (descending)"];
    let mode = ui.state.borrow().options.sorting_mode;
    crate::edits::show_message(ui, &format!("Sorting: {}", names[mode as usize]));
}

/// `loadParentDir`: the parent folder in folder view.
pub fn go_up(ui: &Rc<Ui>) {
    let parent = ui
        .state
        .borrow()
        .model
        .as_ref()
        .and_then(|m| m.directory().parent().map(std::path::Path::to_path_buf));
    if let Some(parent) = parent {
        crate::open_path(ui, &parent);
        if !crate::folder_mode(ui) {
            crate::toggle_folder_view(ui);
        }
    }
}

/// Re-lists the directory right after a file operation and shows whatever is now current.
pub fn refresh_now(ui: &Rc<Ui>) {
    let refreshed = ui.state.borrow_mut().model.as_mut().map(|m| m.refresh());
    if let Some(Err(error)) = refreshed {
        crate::show_status(&ui.status, &error.to_string());
        return;
    }
    reset_shuffle(ui);
    crate::sync_paths(ui);
    if ui.state.borrow().current_path().is_some() {
        crate::load_current(ui);
    } else {
        crate::clear_viewer(ui, Some("No images left in this directory."));
    }
    crate::info::update(ui);
}

/// Event-driven watcher on the open directory (0 Hz idle wakeups); external changes re-list
/// it, invalidate modified caches/thumbnails, and reload the current file if touched.
pub fn watch(ui: &Rc<Ui>) {
    let Some(dir) = ui.state.borrow().model.as_ref().map(|m| m.directory().to_path_buf()) else {
        return;
    };
    let watch_id = NEXT_DIR_WATCH_ID.fetch_add(1, Ordering::Relaxed);
    unregister_watcher(ui.watch_id.replace(watch_id));
    DIR_WATCH_UIS.with(|m| {
        m.borrow_mut().insert(watch_id, Rc::downgrade(ui));
    });

    let pending: Arc<Mutex<Vec<notify::Event>>> = Arc::new(Mutex::new(Vec::new()));
    let scheduled = Arc::new(AtomicBool::new(false));
    let cb_pending = Arc::clone(&pending);
    let cb_scheduled = Arc::clone(&scheduled);

    let watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        let Ok(event) = event else {
            return;
        };
        if !is_change(&event.kind) {
            return;
        }
        if let Ok(mut buf) = cb_pending.lock() {
            buf.push(event);
        }
        if !cb_scheduled.swap(true, Ordering::AcqRel) {
            let events_arc = Arc::clone(&cb_pending);
            let flag = Arc::clone(&cb_scheduled);
            glib::MainContext::default().invoke(move || {
                glib::timeout_add_local_once(WATCH_DEBOUNCE, move || {
                    flag.store(false, Ordering::Release);
                    let batch = events_arc
                        .lock()
                        .map(|mut buf| std::mem::take(&mut *buf))
                        .unwrap_or_default();
                    if batch.is_empty() {
                        return;
                    }
                    DIR_WATCH_UIS.with(|m| {
                        if let Some(ui) = m.borrow().get(&watch_id).and_then(Weak::upgrade) {
                            if ui.watch_id.get() == watch_id {
                                on_directory_events(&ui, &batch);
                            }
                        }
                    });
                });
            });
        }
    });
    let Ok(mut watcher) = watcher else {
        unregister_watcher(ui.watch_id.replace(0));
        return;
    };
    if watcher.watch(&dir, RecursiveMode::NonRecursive).is_err() {
        unregister_watcher(ui.watch_id.replace(0));
        return;
    }
    *ui.watcher.borrow_mut() = Some(watcher);
}

/// Whether an event changes a file's contents or the listing. Reads (open, close after
/// read) and metadata updates are ignored; reacting to them would make every reload
/// trigger another one.
fn is_change(kind: &EventKind) -> bool {
    use notify::event::{AccessKind, AccessMode, ModifyKind};
    match kind {
        EventKind::Create(_) | EventKind::Remove(_) => true,
        EventKind::Modify(ModifyKind::Metadata(_)) => false,
        EventKind::Modify(_) => true,
        EventKind::Access(AccessKind::Close(AccessMode::Write)) => true,
        _ => false,
    }
}

fn on_directory_events(ui: &Rc<Ui>, events: &[notify::Event]) {
    if events.is_empty() {
        return;
    }
    // Evict any modified/removed path from decoded cache, animation cache, and thumbnails
    // so preloaded neighbors and Folder View never show stale pixels.
    {
        let mut state = ui.state.borrow_mut();
        for event in events {
            for p in &event.paths {
                state.cache.remove(p);
                state.frames.remove(p);
                ui.thumbs.invalidate(p);
            }
        }
    }
    let current = ui.state.borrow().current_path();
    let structural = events.iter().any(|e| {
        matches!(
            e.kind,
            EventKind::Create(_) | EventKind::Remove(_) | EventKind::Modify(notify::event::ModifyKind::Name(_))
        )
    });
    let current_touched = current
        .as_ref()
        .is_some_and(|c| events.iter().any(|e| e.paths.iter().any(|p| p == c)));
    if structural {
        let refreshed = ui.state.borrow_mut().model.as_mut().map(|m| m.refresh());
        if let Some(Err(error)) = refreshed {
            eprintln!("directory refresh failed: {error}");
        }
        reset_shuffle(ui);
        crate::sync_paths(ui);
    }
    let now = ui.state.borrow().current_path();
    if now != current || current_touched {
        if now.is_some() {
            crate::reload_current(ui);
        } else {
            crate::clear_viewer(ui, Some("the directory contains no supported images"));
        }
    }
    crate::info::update(ui);
}
