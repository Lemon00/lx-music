//! Instance-scoped notifications. Subscribers own their registrations; emitters
//! do not know about a UI toolkit, scheduler, or application singleton.
use parking_lot::Mutex;
use std::sync::{Arc, Weak};

type Listener<E> = dyn Fn(E) + Send + Sync;

pub struct EventBus<E> {
    listeners: Mutex<Vec<Weak<Listener<E>>>>,
}

impl<E> Default for EventBus<E> {
    fn default() -> Self {
        Self {
            listeners: Mutex::new(Vec::new()),
        }
    }
}

pub struct Subscription<E> {
    _listener: Arc<Listener<E>>,
}

impl<E: Clone> EventBus<E> {
    pub fn subscribe(&self, callback: impl Fn(E) + Send + Sync + 'static) -> Subscription<E> {
        let listener: Arc<Listener<E>> = Arc::new(callback);
        let mut slots = self.listeners.lock();
        // Quiet buses may be subscribed/unsubscribed many times between emits.
        slots.retain(|slot| slot.strong_count() > 0);
        slots.push(Arc::downgrade(&listener));
        Subscription {
            _listener: listener,
        }
    }

    pub fn emit(&self, event: E) {
        let listeners: Vec<_> = {
            let mut slots = self.listeners.lock();
            let live = slots.iter().filter_map(Weak::upgrade).collect();
            slots.retain(|slot| slot.strong_count() > 0);
            live
        };
        // Never call consumer code under the subscription lock.
        for listener in listeners {
            // A database mutation has already committed before it emits. In
            // unwind builds, one consumer must not hide it from other consumers
            // or make the successful mutation appear to have failed.
            if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                listener(event.clone());
            }))
            .is_err()
            {
                eprintln!("事件订阅者 panic；继续通知其他订阅者");
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DataEvent {
    LibraryChanged,
    DownloadsChanged,
    DownloadProgress {
        id: String,
        downloaded: u64,
        total: u64,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quiet_bus_does_not_accumulate_expired_subscriptions() {
        let bus = EventBus::<()>::default();
        for _ in 0..1024 {
            drop(bus.subscribe(|_| {}));
        }
        assert!(bus.listeners.lock().len() <= 1);
    }

    #[test]
    fn panicking_subscriber_does_not_hide_committed_events_from_others() {
        let bus = EventBus::<DataEvent>::default();
        let _broken = bus.subscribe(|_| panic!("fixture subscriber failure"));
        let received = Arc::new(Mutex::new(Vec::new()));
        let target = received.clone();
        let _healthy = bus.subscribe(move |event| target.lock().push(event));
        bus.emit(DataEvent::LibraryChanged);
        bus.emit(DataEvent::DownloadsChanged);
        assert_eq!(
            *received.lock(),
            [DataEvent::LibraryChanged, DataEvent::DownloadsChanged]
        );
    }

    #[test]
    fn subscriptions_are_scoped_and_instances_are_isolated() {
        let first = EventBus::<DataEvent>::default();
        let second = EventBus::<DataEvent>::default();
        let received = Arc::new(Mutex::new(Vec::new()));
        let target = received.clone();
        let subscription = first.subscribe(move |event| target.lock().push(event));
        second.emit(DataEvent::LibraryChanged);
        first.emit(DataEvent::DownloadsChanged);
        drop(subscription);
        first.emit(DataEvent::LibraryChanged);
        assert_eq!(*received.lock(), vec![DataEvent::DownloadsChanged]);
    }
}
