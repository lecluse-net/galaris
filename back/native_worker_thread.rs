//! Own and drain a native worker whose I/O future is local to one runtime.

use std::future::Future;

use tokio::sync::{oneshot, watch};

pub(super) struct LocalWorker {
    label: &'static str,
    stop: watch::Sender<bool>,
    done: oneshot::Receiver<Result<(), String>>,
}

impl LocalWorker {
    pub(super) fn spawn<F, W>(name: &str, label: &'static str, work: W) -> Result<Self, String>
    where
        F: Future<Output = Result<(), String>> + 'static,
        W: FnOnce(watch::Receiver<bool>) -> F + Send + 'static,
    {
        let (stop, halt) = watch::channel(false);
        let (completed, done) = oneshot::channel();
        std::thread::Builder::new().name(name.to_owned()).spawn(move || {
            let result = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|_| format!("could not initialize the {label}"))
                .and_then(|runtime| runtime.block_on(async move { work(halt).await }));
            let _ = completed.send(result);
        }).map_err(|_| format!("could not start the {label}"))?;
        Ok(Self { label, stop, done })
    }

    pub(super) fn stop(&self) {
        let _ = self.stop.send(true);
    }

    pub(super) async fn wait(&mut self) -> Result<(), String> {
        (&mut self.done).await.map_err(|_| format!("{} terminated unexpectedly", self.label))?
    }
}

impl Drop for LocalWorker {
    fn drop(&mut self) {
        self.stop();
    }
}
