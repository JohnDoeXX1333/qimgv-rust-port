//! Thumbnail service: `Thumbnailer` with a `thumbnailerThreads` pool
//! (`upstream/qimgv/components/thumbnailer/thumbnailer.cpp`). Requests are deduplicated and
//! served newest first, so what scrolled into view last is generated first.
//!
//! Event-driven result delivery via `glib::MainContext::default().invoke` (0 Hz idle wakeups,
//! no 16 ms polling timer), generation-tagged jobs so directory switches never stall or
//! poison the cache with stale results, and bounded per-frame UI draining (at most 6 tiles
//! per frame) for stutter-free 60-165Hz scrolling.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use gtk4 as gtk;
use gtk::gdk;
use gtk::glib;
use gtk::prelude::*;

use qimgv_decode::thumbnail::{Thumbnail, ThumbnailCache, thumbnail};

/// Maximum thumbnail textures kept resident in memory per directory; evicted entries
/// reload cheaply from the on-disk thumbnail cache if scrolled back into view.
const MAX_CACHED_TEXTURES: usize = 512;
/// Maximum completed thumbnails applied to GTK widgets in one main-loop turn so bursts
/// do not drop frames while scrolling Folder View.
const MAX_DRAIN_PER_TICK: usize = 6;

type Key = (PathBuf, u32, bool);
type Completed = (u64, u64, Key, Result<Thumbnail, String>);

static NEXT_THUMBS_ID: AtomicU64 = AtomicU64::new(1);

thread_local! {
    static SERVICES: RefCell<HashMap<u64, Weak<Thumbnails>>> = RefCell::default();
}

struct Queue {
    pending: Vec<(u64, u64, Key)>,
    closed: bool,
}

pub struct Thumbnails {
    id: u64,
    queue: Arc<(Mutex<Queue>, Condvar)>,
    inbox: Arc<Mutex<VecDeque<Completed>>>,
    drain_scheduled: Arc<AtomicBool>,
    generation: Arc<AtomicU64>,
    inv_seq: Cell<u64>,
    stale_paths: RefCell<HashMap<PathBuf, u64>>,
    requested: RefCell<HashSet<Key>>,
    done: RefCell<HashMap<Key, (gdk::Texture, String)>>,
    order: RefCell<VecDeque<Key>>,
    /// Pictures currently showing a key; updated when the thumbnail arrives.
    bound: RefCell<HashMap<Key, Vec<glib::WeakRef<gtk::Picture>>>>,
    labels: RefCell<HashMap<Key, Vec<glib::WeakRef<gtk::Label>>>>,
    idle_drain: RefCell<Option<glib::SourceId>>,
}

impl Thumbnails {
    pub fn new(threads: usize, cache: Option<ThumbnailCache>, limit_bytes: u64, mpv: Option<PathBuf>) -> Rc<Self> {
        let id = NEXT_THUMBS_ID.fetch_add(1, Ordering::Relaxed);
        let queue = Arc::new((Mutex::new(Queue { pending: Vec::new(), closed: false }), Condvar::new()));
        let inbox: Arc<Mutex<VecDeque<Completed>>> = Arc::new(Mutex::new(VecDeque::new()));
        let drain_scheduled = Arc::new(AtomicBool::new(false));
        let generation = Arc::new(AtomicU64::new(1));
        let cache = Arc::new(cache);
        let mpv = Arc::new(mpv);

        for _ in 0..threads.max(1) {
            let (queue, inbox, drain_scheduled, generation, cache, mpv) = (
                queue.clone(),
                inbox.clone(),
                drain_scheduled.clone(),
                generation.clone(),
                cache.clone(),
                mpv.clone(),
            );
            let _ = std::thread::Builder::new()
                .name("qimgv-thumb".into())
                .spawn(move || loop {
                    let (job_gen, job_inv, key) = {
                        let (lock, ready) = &*queue;
                        let mut q = lock.lock().expect("queue lock");
                        while q.pending.is_empty() && !q.closed {
                            q = ready.wait(q).expect("queue wait");
                        }
                        if q.closed {
                            return;
                        }
                        q.pending.pop().expect("non-empty")
                    };
                    if generation.load(Ordering::Relaxed) != job_gen {
                        continue;
                    }
                    let result = thumbnail(
                        &key.0,
                        key.1,
                        key.2,
                        cache.as_ref().as_ref(),
                        limit_bytes,
                        mpv.as_deref(),
                    );
                    if generation.load(Ordering::Relaxed) != job_gen {
                        continue;
                    }
                    if let Ok(mut buf) = inbox.lock() {
                        buf.push_back((job_gen, job_inv, key, result));
                    }
                    if !drain_scheduled.swap(true, Ordering::AcqRel) {
                        glib::MainContext::default().invoke(move || {
                            SERVICES.with(|map| {
                                if let Some(svc) = map.borrow().get(&id).and_then(Weak::upgrade) {
                                    svc.drain_step();
                                }
                            });
                        });
                    }
                });
        }

        let rc = Rc::new(Self {
            id,
            queue,
            inbox,
            drain_scheduled,
            generation,
            inv_seq: Cell::new(0),
            stale_paths: RefCell::default(),
            requested: RefCell::default(),
            done: RefCell::default(),
            order: RefCell::default(),
            bound: RefCell::default(),
            labels: RefCell::default(),
            idle_drain: RefCell::default(),
        });
        SERVICES.with(|map| {
            map.borrow_mut().insert(id, Rc::downgrade(&rc));
        });
        rc
    }

    /// Synchronous RAM-cache check so `connect_bind` can paint cached thumbnails in 0 ms
    /// without scheduling a 40 ms debounce timer.
    pub fn try_cached(&self, path: &Path, size: u32, crop: bool) -> Option<(gdk::Texture, String)> {
        let key = (path.to_path_buf(), size, crop);
        self.done.borrow().get(&key).cloned()
    }

    /// Shows the thumbnail for `path` in `picture` (and its size in `label`), generating it
    /// if needed.
    pub fn bind(self: &Rc<Self>, path: PathBuf, size: u32, crop: bool, picture: &gtk::Picture, label: Option<&gtk::Label>) {
        let key = (path, size, crop);
        if let Some((texture, text)) = self.done.borrow().get(&key) {
            picture.set_paintable(Some(texture));
            if let Some(label) = label {
                label.set_text(text);
            }
            return;
        }
        picture.set_paintable(None::<&gdk::Paintable>);
        self.bound.borrow_mut().entry(key.clone()).or_default().push(picture.downgrade());
        if let Some(label) = label {
            label.set_text("");
            self.labels.borrow_mut().entry(key.clone()).or_default().push(label.downgrade());
        }
        let gen = self.generation.load(Ordering::Relaxed);
        let inv = self.inv_seq.get();
        if self.requested.borrow_mut().insert(key.clone()) {
            let (lock, ready) = &*self.queue;
            lock.lock().expect("queue lock").pending.push((gen, inv, key));
            ready.notify_one();
        } else {
            // Already queued: move it to the front (newest first).
            let (lock, _) = &*self.queue;
            let mut q = lock.lock().expect("queue lock");
            if let Some(i) = q.pending.iter().position(|(_, _, k)| *k == key) {
                let item = q.pending.remove(i);
                q.pending.push(item);
            }
        }
    }

    fn drain_step(self: &Rc<Self>) {
        let current_gen = self.generation.load(Ordering::Relaxed);
        let mut batch = Vec::with_capacity(MAX_DRAIN_PER_TICK);
        let mut more_remaining = false;
        {
            if let Ok(mut buf) = self.inbox.lock() {
                while batch.len() < MAX_DRAIN_PER_TICK {
                    match buf.pop_front() {
                        Some(item) => batch.push(item),
                        None => break,
                    }
                }
                more_remaining = !buf.is_empty();
            }
        }

        for (job_gen, job_inv, key, result) in batch {
            if job_gen != current_gen {
                continue;
            }
            if self
                .stale_paths
                .borrow()
                .get(&key.0)
                .is_some_and(|&min_inv| job_inv < min_inv)
            {
                continue;
            }
            let (texture, text) = match result {
                Ok(t) => (crate::canvas::texture_from(&t.image), t.label),
                Err(error) => {
                    eprintln!("thumbnail failed for {}: {error}", key.0.display());
                    (error_texture(), "error".to_owned())
                }
            };
            for picture in self.bound.borrow_mut().remove(&key).unwrap_or_default() {
                if let Some(picture) = picture.upgrade() {
                    if picture.widget_name() == key.0.to_string_lossy().as_ref() {
                        picture.set_paintable(Some(&texture));
                    }
                }
            }
            for label in self.labels.borrow_mut().remove(&key).unwrap_or_default() {
                if let Some(label) = label.upgrade() {
                    if label.widget_name() == key.0.to_string_lossy().as_ref() {
                        label.set_text(&text);
                    }
                }
            }
            let mut done = self.done.borrow_mut();
            let mut order = self.order.borrow_mut();
            if done.insert(key.clone(), (texture, text)).is_none() {
                order.push_back(key);
                while done.len() > MAX_CACHED_TEXTURES {
                    if let Some(evicted) = order.pop_front() {
                        done.remove(&evicted);
                        self.requested.borrow_mut().remove(&evicted);
                    } else {
                        break;
                    }
                }
            }
        }

        if more_remaining {
            if self.idle_drain.borrow().is_none() {
                let weak = Rc::downgrade(self);
                let sid = glib::idle_add_local_once(move || {
                    if let Some(svc) = weak.upgrade() {
                        svc.idle_drain.take();
                        svc.drain_step();
                    }
                });
                *self.idle_drain.borrow_mut() = Some(sid);
            }
        } else {
            self.drain_scheduled.store(false, Ordering::Release);
            // Guard against a worker pushing right between `is_empty()` and `store(false)`.
            let race_item = self.inbox.lock().is_ok_and(|buf| !buf.is_empty());
            if race_item && !self.drain_scheduled.swap(true, Ordering::AcqRel) {
                let weak = Rc::downgrade(self);
                let sid = glib::idle_add_local_once(move || {
                    if let Some(svc) = weak.upgrade() {
                        svc.idle_drain.take();
                        svc.drain_step();
                    }
                });
                *self.idle_drain.borrow_mut() = Some(sid);
            }
        }
    }

    /// Invalidates cached and in-flight thumbnails for one modified/replaced path so Folder
    /// View and thumbnail strip regenerate it on next display.
    pub fn invalidate(&self, path: &Path) {
        let next_inv = self.inv_seq.get() + 1;
        self.inv_seq.set(next_inv);
        self.stale_paths.borrow_mut().insert(path.to_path_buf(), next_inv);
        self.done.borrow_mut().retain(|k, _| k.0 != path);
        self.requested.borrow_mut().retain(|k| k.0 != path);
        self.order.borrow_mut().retain(|k| k.0 != path);
        self.bound.borrow_mut().retain(|k, _| k.0 != path);
        self.labels.borrow_mut().retain(|k, _| k.0 != path);
        if let Ok(mut q) = self.queue.0.lock() {
            q.pending.retain(|(_, _, k)| k.0 != path);
        }
    }

    /// Drops generated thumbnails for a directory switch (`unloadThumbs`).
    pub fn clear(&self) {
        self.generation.fetch_add(1, Ordering::Relaxed);
        let (lock, _) = &*self.queue;
        if let Ok(mut q) = lock.lock() {
            q.pending.clear();
        }
        if let Ok(mut buf) = self.inbox.lock() {
            buf.clear();
        }
        if let Some(id) = self.idle_drain.take() {
            id.remove();
        }
        self.drain_scheduled.store(false, Ordering::Release);
        self.stale_paths.borrow_mut().clear();
        self.requested.borrow_mut().clear();
        self.done.borrow_mut().clear();
        self.order.borrow_mut().clear();
        self.bound.borrow_mut().clear();
        self.labels.borrow_mut().clear();
    }
}

impl Drop for Thumbnails {
    fn drop(&mut self) {
        self.generation.fetch_add(1, Ordering::Relaxed);
        if let Some(id) = self.idle_drain.take() {
            id.remove();
        }
        let (lock, ready) = &*self.queue;
        if let Ok(mut q) = lock.lock() {
            q.closed = true;
            q.pending.clear();
        }
        ready.notify_all();
        let id = self.id;
        SERVICES.with(|map| {
            map.borrow_mut().remove(&id);
        });
    }
}

fn error_texture() -> gdk::Texture {
    let bytes = glib::Bytes::from_owned(vec![80u8, 0, 0, 255]);
    gdk::MemoryTexture::new(1, 1, gdk::MemoryFormat::R8g8b8a8, &bytes, 4).upcast()
}
