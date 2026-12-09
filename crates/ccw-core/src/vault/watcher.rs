//! Live macOS FSEvents watcher (`notify`) with zero-polling async wakeups.
//!
//! Ignores `.ccwriter/`, hidden dot-folders, and CC Writer atomic temp files
//! (`.*.ccwtmp`) so internal saves and metadata writes do not cause spurious reloads.

use crate::vault::VaultError;
use crate::vault::tree::is_markdown_file_name;
use notify::event::{CreateKind, ModifyKind, RemoveKind};
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use std::collections::VecDeque;
use std::future::Future;
use std::path::{Component, Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

/// High-level filesystem event emitted by [`VaultWatcher`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VaultWatchEvent {
    /// Vault directory structure changed (file/folder created, removed, or renamed).
    TreeChanged,
    /// A `.md` file inside the vault was modified on disk.
    FileModified(PathBuf),
    /// A `.md` file inside the vault was removed or moved away.
    FileRemoved(PathBuf),
}

struct ChannelState<T> {
    queue: VecDeque<T>,
    waker: Option<Waker>,
    closed: bool,
}

/// Lock-free-wakeup, zero-polling async receiver driven directly by `notify`'s
/// FSEvents callback thread via `std::task::Waker`.
pub struct AsyncEventReceiver<T> {
    state: Arc<Mutex<ChannelState<T>>>,
}

impl<T> AsyncEventReceiver<T> {
    /// Asynchronously wait for the next event, or `None` when the watcher is dropped.
    pub fn recv(&self) -> RecvFuture<T> {
        RecvFuture {
            state: Arc::clone(&self.state),
        }
    }

    /// Non-blocking drain of all currently queued events (useful for batching bursts).
    pub fn drain_pending(&self) -> Vec<T> {
        let mut guard = self.state.lock().expect("watcher channel poisoned");
        guard.queue.drain(..).collect()
    }
}

pub struct RecvFuture<T> {
    state: Arc<Mutex<ChannelState<T>>>,
}

impl<T> Future for RecvFuture<T> {
    type Output = Option<T>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let mut guard = self.state.lock().expect("watcher channel poisoned");
        if let Some(item) = guard.queue.pop_front() {
            return Poll::Ready(Some(item));
        }
        if guard.closed {
            return Poll::Ready(None);
        }
        guard.waker = Some(cx.waker().clone());
        Poll::Pending
    }
}

struct AsyncEventSender<T> {
    state: Arc<Mutex<ChannelState<T>>>,
}

impl<T> AsyncEventSender<T> {
    fn send(&self, item: T) {
        let waker = {
            let mut guard = self.state.lock().expect("watcher channel poisoned");
            if guard.closed {
                return;
            }
            guard.queue.push_back(item);
            guard.waker.take()
        };
        if let Some(w) = waker {
            w.wake();
        }
    }
}

impl<T> Drop for AsyncEventSender<T> {
    fn drop(&mut self) {
        let waker = {
            let mut guard = self.state.lock().expect("watcher channel poisoned");
            guard.closed = true;
            guard.waker.take()
        };
        if let Some(w) = waker {
            w.wake();
        }
    }
}

fn async_channel<T>() -> (AsyncEventSender<T>, AsyncEventReceiver<T>) {
    let state = Arc::new(Mutex::new(ChannelState {
        queue: VecDeque::new(),
        waker: None,
        closed: false,
    }));
    (
        AsyncEventSender {
            state: Arc::clone(&state),
        },
        AsyncEventReceiver { state },
    )
}

/// Active macOS FSEvents watcher for a vault directory.
/// Dropping this handle stops watching and closes its [`AsyncEventReceiver`].
pub struct VaultWatcher {
    _watcher: RecommendedWatcher,
    root: PathBuf,
}

impl VaultWatcher {
    /// Start watching `vault_root` recursively using macOS FSEvents.
    pub fn start(
        vault_root: impl AsRef<Path>,
    ) -> Result<(Self, AsyncEventReceiver<VaultWatchEvent>), VaultError> {
        let root = vault_root.as_ref().to_path_buf();
        let canonical_root = std::fs::canonicalize(&root).unwrap_or_else(|_| root.clone());
        let (tx, rx) = async_channel();
        let filter_root = canonical_root.clone();

        let mut watcher =
            notify::recommended_watcher(move |res: notify::Result<Event>| match res {
                Ok(event) => {
                    for watch_ev in classify_notify_event(&filter_root, &event) {
                        tx.send(watch_ev);
                    }
                }
                Err(_) => {
                    // On watcher error (e.g. queue overflow), prompt a clean tree rescan.
                    tx.send(VaultWatchEvent::TreeChanged);
                }
            })?;

        watcher.watch(&canonical_root, RecursiveMode::Recursive)?;

        Ok((
            Self {
                _watcher: watcher,
                root,
            },
            rx,
        ))
    }

    pub fn root(&self) -> &Path {
        &self.root
    }
}

/// Returns `true` if `path` lies inside a hidden dot-folder or is a hidden/temp file
/// (such as `.ccwriter/`, `.git/`, `.DS_Store`, or `.*.ccwtmp`) relative to `vault_root`.
pub fn is_ignored_vault_path(vault_root: &Path, path: &Path) -> bool {
    let rel = path.strip_prefix(vault_root).unwrap_or(path);
    for comp in rel.components() {
        if let Component::Normal(os) = comp
            && let Some(s) = os.to_str()
            && s.starts_with('.')
        {
            return true;
        }
    }
    false
}

/// Classify a raw `notify::Event` into filtered [`VaultWatchEvent`]s.
pub fn classify_notify_event(vault_root: &Path, event: &Event) -> Vec<VaultWatchEvent> {
    let mut out = Vec::new();
    let mut tree_changed = false;

    for path in &event.paths {
        if is_ignored_vault_path(vault_root, path) {
            continue;
        }
        let is_md = path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(is_markdown_file_name);

        match event.kind {
            EventKind::Create(CreateKind::File | CreateKind::Folder | CreateKind::Any) => {
                tree_changed = true;
                if is_md {
                    out.push(VaultWatchEvent::FileModified(path.clone()));
                }
            }
            EventKind::Remove(RemoveKind::File | RemoveKind::Folder | RemoveKind::Any) => {
                tree_changed = true;
                if is_md {
                    out.push(VaultWatchEvent::FileRemoved(path.clone()));
                }
            }
            EventKind::Modify(ModifyKind::Name(_)) => {
                tree_changed = true;
                if is_md {
                    if path.exists() {
                        out.push(VaultWatchEvent::FileModified(path.clone()));
                    } else {
                        out.push(VaultWatchEvent::FileRemoved(path.clone()));
                    }
                }
            }
            EventKind::Modify(ModifyKind::Data(_) | ModifyKind::Any) => {
                if is_md {
                    out.push(VaultWatchEvent::FileModified(path.clone()));
                }
            }
            EventKind::Any => {
                tree_changed = true;
                if is_md {
                    if path.exists() {
                        out.push(VaultWatchEvent::FileModified(path.clone()));
                    } else {
                        out.push(VaultWatchEvent::FileRemoved(path.clone()));
                    }
                }
            }
            _ => {}
        }
    }

    if tree_changed {
        out.insert(0, VaultWatchEvent::TreeChanged);
    }

    out
}
