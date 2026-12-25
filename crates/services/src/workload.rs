use std::future::Future;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

/// Everything the process has to finish before it may exit: background jobs, ticks and requests.
#[derive(Clone)]
pub struct Workload {
    running: TaskTracker,
    shutdown: CancellationToken,
    /// Only a successful request moves this, so ticks and failed requests cannot keep the process up.
    active_at: Arc<Mutex<Instant>>,
}

impl Default for Workload {
    fn default() -> Self {
        Self {
            running: TaskTracker::new(),
            shutdown: CancellationToken::new(),
            active_at: Arc::new(Mutex::new(Instant::now())),
        }
    }
}

impl Workload {
    /// Runs a job in the background. A shutdown cancels it at its next await point.
    pub fn spawn(&self, job: impl Future<Output = ()> + Send + 'static) {
        let shutdown = self.shutdown.clone();
        self.running.spawn(async move {
            shutdown.run_until_cancelled(job).await;
        });
    }

    /// Runs work that must not stop halfway. It continues when the caller is dropped, and a shutdown waits
    /// for it.
    pub async fn run_to_completion<T: Send + 'static>(
        &self,
        work: impl Future<Output = T> + Send + 'static,
    ) -> T {
        match self.running.spawn(work).await {
            Ok(output) => output,
            Err(error) => std::panic::resume_unwind(error.into_panic()),
        }
    }

    /// Runs `tick` now and then once per `interval` until shutdown.
    pub fn repeat<F, Tick>(&self, interval: Duration, tick: F)
    where
        F: Fn() -> Tick + Send + Sync + 'static,
        Tick: Future<Output = ()> + Send,
    {
        let workload = self.clone();
        tokio::spawn(async move {
            let ticks = async {
                loop {
                    workload.running.track_future(tick()).await;
                    tokio::time::sleep(interval).await;
                }
            };
            workload.shutdown.run_until_cancelled(ticks).await;
        });
    }

    /// Restarts the idle clock.
    pub fn touch(&self) {
        *self.active_at.lock().unwrap_or_else(PoisonError::into_inner) = Instant::now();
    }

    /// Returns once nothing has run for `after` since the last successful request.
    pub async fn wait_until_idle(&self, after: Duration) {
        const LONGEST_CHECK_INTERVAL: Duration = Duration::from_secs(5);
        let check_interval = LONGEST_CHECK_INTERVAL.min(after / 4);
        while !self.is_idle(after) {
            tokio::time::sleep(check_interval).await;
        }
    }

    fn is_idle(&self, after: Duration) -> bool {
        let active_at = *self.active_at.lock().unwrap_or_else(PoisonError::into_inner);
        self.running.is_empty() && active_at.elapsed() >= after
    }

    /// Cancels the background jobs and starts no new ones.
    pub fn cancel_jobs(&self) {
        self.shutdown.cancel();
    }

    /// Waits for what cannot be interrupted.
    pub async fn finish(&self) {
        self.running.close();
        self.running.wait().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINUTE: Duration = Duration::from_secs(60);

    #[tokio::test(start_paused = true)]
    async fn is_idle_only_when_nothing_runs_and_no_request_succeeded_lately() {
        let workload = Workload::default();
        let started = Instant::now();
        let request = workload.clone();
        workload.spawn(async move {
            tokio::time::sleep(5 * MINUTE).await;
            request.touch();
        });
        workload.wait_until_idle(2 * MINUTE).await;
        assert!(started.elapsed() >= 7 * MINUTE);
    }

    #[tokio::test(start_paused = true)]
    async fn ticks_do_not_move_the_idle_clock() {
        let workload = Workload::default();
        let started = Instant::now();
        workload.repeat(MINUTE, || tokio::time::sleep(Duration::from_secs(1)));
        workload.wait_until_idle(2 * MINUTE).await;
        assert!(started.elapsed() < 3 * MINUTE);
    }

    #[tokio::test(start_paused = true)]
    async fn shutdown_cancels_jobs_but_waits_for_uninterrupted_work() {
        let workload = Workload::default();
        workload.spawn(std::future::pending());
        let started = Instant::now();
        let mut save = Box::pin(workload.run_to_completion(tokio::time::sleep(MINUTE)));
        assert!(futures::poll!(&mut save).is_pending());
        drop(save);
        workload.cancel_jobs();
        workload.finish().await;
        assert!(started.elapsed() >= MINUTE);
    }
}
