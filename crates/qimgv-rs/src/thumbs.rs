//! Thumbnail service: `Thumbnailer` with a `thumbnailerThreads` pool
//! (`upstream/qimgv/components/thumbnailer/thumbnailer.cpp`). Requests are deduplicated and
//! served newest first, so what scrolled into view last is generated first. Results reach
//! the GTK thread through a channel polled while work is outstanding.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::time::Duration;

use gtk4 as gtk;
use gtk::gdk;
use gtk::glib;
use gtk::prelude::*;

use qimgv_decode::thumbnail::{Thumbnail, ThumbnailCache, thumbnail};

const POLL: Duration = Duration::from_millis(16);
/// Maximum thumbnail textures kept resident in memory per directory; evicted entries
/// reload cheaply from the on-disk thumbnail cache if scrolled back into view.
const MAX_CACHED_TEXTURES: usize = 512;

type Key = (PathBuf, u32, bool);

struct Queue {
    pending: Vec<Key>,
    closed: bool,
}

pub struct Thumbnails {
    queue: Arc<(Mutex<Queue>, Condvar)>,
    results: mpsc::Receiver<(Key, Result<Thumbnail, String>)>,
    requested: RefCell<HashSet<Key>>,
    done: RefCell<HashMap<Key, (gdk::Texture, String)>>,
    order: RefCell<VecDeque<Key>>,
    /// Pictures currently showing a key; updated when the thumbnail arrives.
    bound: RefCell<HashMap<Key, Vec<glib::WeakRef<gtk::Picture>>>>,
    labels: RefCell<HashMap<Key, Vec<glib::WeakRef<gtk::Label>>>>,
    polling: RefCell<Option<glib::SourceId>>,
}

impl Thumbnails {
    pub fn new(threads: usize, cache: Option<ThumbnailCache>, limit_bytes: u64, mpv: Option<PathBuf>) -> Rc<Self> {
        let queue = Arc::new((Mutex::new(Queue { pending: Vec::new(), closed: false }), Condvar::new()));
        let (tx, rx) = mpsc::channel();
        let cache = Arc::new(cache);
        let mpv = Arc::new(mpv);
        for _ in 0..threads.max(1) {
            let (queue, tx, cache, mpv) = (queue.clone(), tx.clone(), cache.clone(), mpv.clone());
            std::thread::spawn(move || loop {
                let key = {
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
                let result = thumbnail(&key.0, key.1, key.2, cache.as_ref().as_ref(), limit_bytes, mpv.as_deref());
                if tx.send((key, result)).is_err() {
                    return;
                }
            });
        }
        Rc::new(Self {
            queue,
            results: rx,
            requested: RefCell::default(),
            done: RefCell::default(),
            order: RefCell::default(),
            bound: RefCell::default(),
            labels: RefCell::default(),
            polling: RefCell::default(),
        })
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
        if self.requested.borrow_mut().insert(key.clone()) {
            let (lock, ready) = &*self.queue;
            lock.lock().expect("queue lock").pending.push(key);
            ready.notify_one();
        } else {
            // Already queued: move it to the front (newest first).
            let (lock, _) = &*self.queue;
            let mut q = lock.lock().expect("queue lock");
            if let Some(i) = q.pending.iter().position(|k| *k == key) {
                let k = q.pending.remove(i);
                q.pending.push(k);
            }
        }
        self.ensure_polling();
    }

    fn ensure_polling(self: &Rc<Self>) {
        if self.polling.borrow().is_some() {
            return;
        }
        let weak = Rc::downgrade(self);
        let started = std::time::Instant::now();
        let id = glib::timeout_add_local(POLL, move || {
            let Some(this) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            this.drain();
            if this.done.borrow().len() >= this.requested.borrow().len() {
                eprintln!(
                    "thumbnails: {} done in {} ms since the batch started",
                    this.done.borrow().len(),
                    started.elapsed().as_millis()
                );
                this.polling.take();
                return glib::ControlFlow::Break;
            }
            glib::ControlFlow::Continue
        });
        *self.polling.borrow_mut() = Some(id);
    }

    fn drain(&self) {
        for (key, result) in self.results.try_iter() {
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
    }

    /// Drops generated thumbnails for a directory switch (`unloadThumbs`).
    pub fn clear(&self) {
        let (lock, _) = &*self.queue;
        lock.lock().expect("queue lock").pending.clear();
        self.requested.borrow_mut().clear();
        self.done.borrow_mut().clear();
        self.order.borrow_mut().clear();
        self.bound.borrow_mut().clear();
        self.labels.borrow_mut().clear();
    }
}

impl Drop for Thumbnails {
    fn drop(&mut self) {
        let (lock, ready) = &*self.queue;
        if let Ok(mut q) = lock.lock() {
            q.closed = true;
        }
        ready.notify_all();
    }
}

fn error_texture() -> gdk::Texture {
    let bytes = glib::Bytes::from_owned(vec![80u8, 0, 0, 255]);
    gdk::MemoryTexture::new(1, 1, gdk::MemoryFormat::R8g8b8a8, &bytes, 4).upcast()
}
