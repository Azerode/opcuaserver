# Solution — Step 36, hot reload

[Statement](../steps/36-hot-reload.md) · Reference code: fastua's [`reload.rs`](../../../crates/fastua/src/reload.rs).

## Solution 36.1 — The inotify watcher

[`Watcher::arm`](../../../crates/fastua/src/reload.rs#L159) · [`wait_for_change`](../../../crates/fastua/src/reload.rs#L202)

**Approach, step by step:**

1. Decide what is a change: a file written and closed, renamed in or out, created, deleted, modified; the directory itself deleted or moved.
2. Arm: a fresh inotify instance, a watch on the directory and each of its sub-directories.
3. Wait: block in `poll` until an event arrives, then keep reading events until none arrives for `DEBOUNCE`.
4. Re-arm (new sub-directories, a directory replaced) and return.

```rust
fn arm(&mut self) {
    if self.fd >= 0 {
        unsafe { libc::close(self.fd) };
        self.fd = -1;
    }
    let fd = unsafe { libc::inotify_init1(libc::IN_CLOEXEC) };
    if fd < 0 {
        return;
    }
    let mut stack = vec![self.dir.clone()];
    let mut watched = 0;
    while let Some(d) = stack.pop() {
        let Ok(c) = CString::new(d.as_os_str().as_bytes()) else { continue };
        if unsafe { libc::inotify_add_watch(fd, c.as_ptr(), MASK) } >= 0 {
            watched += 1;
        }
        if let Ok(rd) = std::fs::read_dir(&d) {
            for e in rd.flatten() {
                if e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                    stack.push(e.path());
                }
            }
        }
    }
    if watched == 0 {
        unsafe { libc::close(fd) };
        return;
    }
    self.fd = fd;
}
```

```rust
fn poll(&self, timeout: Duration) -> bool {
    let mut p = libc::pollfd { fd: self.fd, events: libc::POLLIN, revents: 0 };
    let r = unsafe { libc::poll(&mut p, 1, timeout.as_millis() as i32) };
    r > 0
}

fn drain(&self) {
    let mut buf = [0u8; 4096];
    unsafe { libc::read(self.fd, buf.as_mut_ptr().cast(), buf.len()) };
}

pub fn wait_for_change(&mut self) {
    loop {
        if self.fd < 0 {
            // Directory missing: retry until it comes back.
            std::thread::sleep(Duration::from_millis(500));
            self.arm();
            if self.fd >= 0 {
                return;
            }
            continue;
        }
        if !self.poll(Duration::from_secs(3600)) {
            continue;
        }
        self.drain();
        while self.poll(DEBOUNCE) {
            self.drain();
        }
        self.arm();
        return;
    }
}
```

**How it works:** the thread spends its life in `poll` with a one-hour timeout: no CPU while nothing changes. `drain` reads up to 4 KiB of events and throws them away: the watcher does not need to know which file changed, since the reload reads the whole directory anyway. Re-arming after every change costs a directory walk, a few microseconds for a configuration directory, and keeps the watch list right without tracking each `IN_CREATE` of a directory. When the directory is gone, `arm` leaves `fd` at −1 and `wait_for_change` returns once to let the store try (and fail, keeping its snapshot), then polls every 500 ms until the directory is back.

**Common mistakes:** watching only the top directory (files in sub-directories are part of the configuration, step 18); one `read` with a buffer too small for one event (an event carries the file name: 4 KiB holds many).

## Solution 36.2 — The polling watcher

[`Watcher::fingerprint`](../../../crates/fastua/src/reload.rs#L254)

```rust
fn fingerprint(&self) -> Vec<(PathBuf, u64, Option<SystemTime>)> {
    crate::config::list_files(&self.dir)
        .unwrap_or_default()
        .into_iter()
        .map(|p| {
            let m = std::fs::metadata(&p).ok();
            let size = m.as_ref().map(|m| m.len()).unwrap_or(0);
            let mtime = m.and_then(|m| m.modified().ok());
            (p, size, mtime)
        })
        .collect()
}

pub fn wait_for_change(&mut self) {
    loop {
        std::thread::sleep(Duration::from_millis(250));
        let now = self.fingerprint();
        if now != self.last {
            std::thread::sleep(DEBOUNCE);
            self.last = self.fingerprint();
            return;
        }
    }
}
```

**How it works:** `list_files` (step 18) returns the configuration files sorted, so two fingerprints of the same directory compare equal. A change of size or modification time, a new file or a removed one makes them differ; the watcher then waits `DEBOUNCE` and takes the fingerprint again as its new reference, so a burst that ends within that pause is one reload. A missing directory gives an empty list: the first pass after its removal reports a change (the store keeps its snapshot), and its return another one.

**Common mistakes:** reading the files' contents to compare them (correct, but it reads the whole configuration four times a second).

## Solution 36.3 — The reload thread

[`Store::watch`](../../../crates/fastua/src/reload.rs#L99)

```rust
pub fn watch(self: &Arc<Self>) -> std::io::Result<std::thread::JoinHandle<()>> {
    let store = self.clone();
    // Armed before returning, so no change made after this call is missed.
    let mut watcher = Watcher::new(&store.dir);
    std::thread::Builder::new().name("fastua-reload".into()).spawn(move || loop {
        watcher.wait_for_change();
        match store.reload() {
            Ok(g) => {
                let s = store.load();
                let msg = format!(
                    "configuration reloaded (generation {g}, {} nodes, {} namespaces)",
                    s.len(),
                    s.namespaces.len()
                );
                crate::log!("{msg}");
                store.raise(crate::events::types::BASE_MODEL_CHANGE_EVENT_TYPE, &msg, 100);
            }
            Err(e) => {
                let msg = format!("configuration rejected, keeping previous one: {e}");
                crate::log!("{msg}");
                store.raise(crate::events::types::SYSTEM_EVENT_TYPE, &msg, 700);
            }
        }
    })
}
```

**How it works:** `self: &Arc<Self>` lets the method clone the `Arc` into the thread: the store lives as long as the server or the watcher needs it. The watcher is built on the caller's thread, so the inotify watches exist (or the first fingerprint is taken) before `watch` returns. The event goes through `raise` (step 30), which does nothing when no client listens to events.

**Common mistakes:** `store.reload().unwrap()` in the thread (the first broken file kills the watcher, and nobody notices that the server stopped following its configuration).

## When you are done — the answer

**`rm -rf config && cp -r new-config config`.** `rm` deletes the files then the directory: inotify reports the deletions and `IN_DELETE_SELF`. After the quiet period the watcher re-arms, finds no directory and returns; `reload` fails, the clients keep the previous address space and receive a "configuration rejected" SystemEvent. Every 500 ms the watcher tries again. If it finds `config` while `cp` is still copying, it returns at once and the store loads the files copied **so far**: the namespaces of the files not yet copied disappear (a BaseModelChangeEvent, then Bad_NodeIdUnknown on those nodes' monitored items), and come back at the next reload, triggered by the rest of the copy. Values of the nodes that vanished for a moment are lost: their cells were dropped with the snapshot.

**`cp -r new-config config.tmp && mv config config.old && mv config.tmp config`.** The copy happens outside the watched directory. The first `mv` moves the watched directory away (`IN_MOVE_SELF`); after the quiet period the watcher re-arms on the path `config`, which is either missing for an instant (one rejected event, then the 500 ms retry finds the new directory) or already the new, complete one. The store never sees a half-copied configuration, and the nodes that are in both versions keep their cells and values. Replacing a directory with a rename is atomic; deleting and copying is not.

## Going further

- Main course: [module 4](../../modules/04-values-and-reload.md), the exercises on `Store` and the generation check.
- Replace the polling watcher on macOS with kqueue (`EVFILT_VNODE` on the directory and each file) or on Windows with `ReadDirectoryChangesW`, and measure the second line of the bench on that system.
- A reload rebuilds everything, even when one file of a hundred changed. Sketch an incremental reload (rebuild only the namespaces of the files that changed) and what it would cost in code: is 20 ms per 10 000 variables worth it?
