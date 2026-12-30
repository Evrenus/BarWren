//! The store, shared between the server, the window and the feed.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tokio::sync::Notify;

use crate::clock;
use crate::store::Store;

#[derive(Default)]
pub struct Hub {
    store: Mutex<Store>,
    changed: Notify,
}

pub type StoreHandle = Arc<Hub>;

impl Hub {
    pub fn new() -> StoreHandle {
        Arc::default()
    }

    /// Runs `change` on the store and wakes the feed.
    pub fn change<T>(&self, change: impl FnOnce(&mut Store, Duration) -> T) -> T {
        let result = self.access(change);
        self.changed.notify_one();
        result
    }

    /// Runs `access` on the store without waking the feed.
    pub fn access<T>(&self, access: impl FnOnce(&mut Store, Duration) -> T) -> T {
        // A panic in one connection must not stop the others.
        let mut store = self.store.lock().unwrap_or_else(PoisonError::into_inner);
        access(&mut store, clock::now())
    }

    /// Waits for a change. One that came before the call is not lost. Only for one waiter.
    pub(crate) async fn changed(&self) {
        self.changed.notified().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_panic_does_not_lock_the_others_out() {
        let hub = Hub::new();
        let broken = hub.clone();
        let result = std::thread::spawn(move || broken.change(|_, _| panic!("test"))).join();
        assert!(result.is_err());
        assert!(hub.access(|store, _| store.is_empty()));
    }
}
