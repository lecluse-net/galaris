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

/// A named, asynchronous event with one responder for a side effect.
/// H describes the payload and reply, including any borrowed transaction.
/// The caller owns the future, so cancellation never detaches a background task.
pub struct Request<H> {
    name: &'static str,
    responder: std::sync::OnceLock<H>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Unhandled(pub &'static str);

impl std::fmt::Display for Unhandled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "No responder subscribed to {}", self.0)
    }
}

impl std::error::Error for Unhandled {}

pub type Reply<'a, T> = std::pin::Pin<Box<dyn Future<Output = T> + Send + 'a>>;

impl<H> Request<H> {
    pub const fn new(name: &'static str) -> Self {
        Self { name, responder: std::sync::OnceLock::new() }
    }

    pub fn subscribe(&self, handler: H) -> Result<(), H> {
        self.responder.set(handler)
    }

    pub async fn emit<I, F: Future>(&self, data: I) -> Result<F::Output, Unhandled>
    where
        H: Fn(I) -> F,
    {
        let respond = self.responder.get().ok_or(Unhandled(self.name))?;
        Ok(respond(data).await)
    }
}
