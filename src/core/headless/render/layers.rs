//! One built copy of the art per list of server packs, dropped after a minute without a picture.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

const IDLE: Duration = Duration::from_secs(60);
const SWEEP: Duration = Duration::from_secs(10);

type Held<T> = Vec<(Vec<String>, Arc<T>, Instant)>;

/// Copies of the art, each for the pack hashes it was built from.
pub struct Cache<T> {
    held: Mutex<Held<T>>,
}

impl<T: Send + Sync + 'static> Cache<T> {
    pub const fn new() -> Self {
        Self { held: Mutex::new(Vec::new()) }
    }

    fn lock(&self) -> MutexGuard<'_, Held<T>> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The copy built for `key`, if one is held; it counts as used.
    pub fn get(&self, key: &[String]) -> Option<Arc<T>> {
        let mut held = self.lock();
        let found = held.iter_mut().find(|l| l.0 == key)?;
        found.2 = Instant::now();
        Some(Arc::clone(&found.1))
    }

    /// Keeps `art` for `key` and starts the sweep that drops it again when it is idle.
    pub fn put(&'static self, key: Vec<String>, art: Arc<T>) {
        let mut held = self.lock();
        let first = held.is_empty();
        held.push((key, art, Instant::now()));
        drop(held);
        if first {
            let swept = std::thread::Builder::new().name("render-layers".into()).spawn(move || {
                loop {
                    std::thread::sleep(SWEEP);
                    let mut held = self.lock();
                    held.retain(|l| l.2.elapsed() < IDLE);
                    if held.is_empty() {
                        return;
                    }
                }
            });
            if swept.is_err() {
                self.lock().clear();
            }
        }
    }
}
