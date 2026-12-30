//! In-process signals. Each owner chooses a payload and the lifetime of its emitter.
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

type Handler<T> = Arc<dyn Fn(&T) + Send + Sync>;

#[must_use = "Keep the subscription to unsubscribe later"]
pub struct Subscription<T> {
    name: &'static str,
    handler: std::sync::Weak<dyn Fn(&T) + Send + Sync>,
}

pub struct Events<T> {
    handlers: Mutex<HashMap<&'static str, Vec<Handler<T>>>>,
}

impl<T> Default for Events<T> {
    fn default() -> Self {
        Self { handlers: Mutex::default() }
    }
}

impl<T> Events<T> {
    pub fn on(
        &self,
        name: &'static str,
        callback: impl Fn(&T) + Send + Sync + 'static,
    ) -> Subscription<T> {
        let handler: Handler<T> = Arc::new(callback);
        let subscription = Subscription { name, handler: Arc::downgrade(&handler) };
        self.handlers.lock().unwrap().entry(name).or_default().push(handler);
        subscription
    }

    pub fn off(&self, subscription: Subscription<T>) {
        let Some(handler) = subscription.handler.upgrade() else { return };
        let mut handlers = self.handlers.lock().unwrap();
        if let Some(list) = handlers.get_mut(subscription.name) {
            list.retain(|entry| !Arc::ptr_eq(entry, &handler));
            if list.is_empty() {
                handlers.remove(subscription.name);
            }
        }
    }

    /// Take a snapshot before calling user code. A handler can emit or change
    /// subscriptions without holding the registry lock or affecting this round.
    pub fn emit(&self, name: &str, data: &T) {
        let subscribers = self.handlers.lock().unwrap().get(name).cloned();
        if let Some(list) = subscribers {
            for handler in list {
                handler(data);
            }
        }
    }
}

#[cfg(test)]
#[path = "tests/unit/mod.rs"]
mod tests;
