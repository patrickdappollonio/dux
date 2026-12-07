//! `GET /api/v1/resources`: the REST read behind the web Task Manager. Samples
//! CPU/RSS single-flight with a short TTL, so concurrent browsers collapse to one
//! sysinfo walk and one younger than [`CACHE_TTL`] is served directly.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::response::IntoResponse;
use axum::{Json, Router, extract::State, response::Response, routing::get};
use serde::Serialize;
use tokio::sync::watch;

use dux_core::resource_stats::ResourceCollector;
use dux_core::viewmodel::ResourceStatsView;

use crate::answer::{Answer, not_sent, task_failed};
use crate::engine_actor::EngineHandle;
use crate::server::AppState;

/// How long a sample is served before a fresh walk; one second matches the poll
/// cadence, so browsers polling in step still cost one process walk per second.
const CACHE_TTL: Duration = Duration::from_secs(1);

/// Lock a `Mutex` poison-tolerantly: these caches are re-established by the next
/// sample, so a poisoned guard beats a panic in every later request.
fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The 200 body: `{ "rows": [...] }`.
#[derive(Serialize)]
struct ResourcesResponseBody {
    rows: Vec<ResourceStatsView>,
}

struct Cached {
    at: Instant,
    rows: Vec<ResourceStatsView>,
}

type SampleResult = Result<Vec<ResourceStatsView>, Box<Answer>>;

/// The resource-monitor sampler behind `GET /api/v1/resources`, with a
/// single-flight walk and a short cache.
pub(crate) struct ResourceService {
    engine: EngineHandle,
    /// The web's own sampler, held across samples because sysinfo derives
    /// per-process CPU from the delta between two refreshes.
    collector: Arc<Mutex<ResourceCollector>>,
    cache: Mutex<Option<Cached>>,
    /// Single-flight slot: `Some` while a walk is in progress. Late callers clone
    /// the receiver and await it rather than starting a second walk.
    inflight: Mutex<Option<watch::Receiver<Option<SampleResult>>>>,
    /// Total sysinfo walks run. Test instrumentation for the single-flight and
    /// TTL tests.
    collect_count: AtomicUsize,
    /// Test instrumentation: make the sysinfo walk panic.
    #[cfg(test)]
    walk_panics: std::sync::atomic::AtomicBool,
}

impl ResourceService {
    pub(crate) fn new(engine: EngineHandle) -> Arc<Self> {
        Arc::new(Self {
            engine,
            collector: Arc::new(Mutex::new(ResourceCollector::new())),
            cache: Mutex::new(None),
            inflight: Mutex::new(None),
            collect_count: AtomicUsize::new(0),
            #[cfg(test)]
            walk_panics: std::sync::atomic::AtomicBool::new(false),
        })
    }

    /// Serve the current sample, taking a fresh one under single-flight when the
    /// cache is cold or stale. Never serves cached data once the engine has
    /// stopped or fails to answer.
    pub(crate) async fn get(self: &Arc<Self>) -> SampleResult {
        if self.engine.is_stopped() {
            *lock(&self.cache) = None;
            return Err(Box::new(not_sent()));
        }
        if let Some(rows) = self.read_fresh() {
            return Ok(rows);
        }
        self.sample_cached().await
    }

    /// The cached rows if the entry is younger than [`CACHE_TTL`].
    fn read_fresh(&self) -> Option<Vec<ResourceStatsView>> {
        let cache = lock(&self.cache);
        match cache.as_ref() {
            Some(c) if c.at.elapsed() < CACHE_TTL => Some(c.rows.clone()),
            _ => None,
        }
    }

    /// Single-flight wrapper around [`Self::sample`]: one walk at a time; late
    /// callers await the owner and re-elect if it was cancelled before finishing.
    async fn sample_cached(self: &Arc<Self>) -> SampleResult {
        loop {
            enum Role {
                Owner(watch::Sender<Option<SampleResult>>),
                Waiter(watch::Receiver<Option<SampleResult>>),
            }
            let role = {
                let mut inflight = lock(&self.inflight);
                if let Some(rx) = inflight.as_ref() {
                    Role::Waiter(rx.clone())
                } else {
                    let (tx, rx) = watch::channel(None);
                    *inflight = Some(rx);
                    Role::Owner(tx)
                }
            };
            match role {
                Role::Owner(tx) => return self.run_owned_sample(tx).await,
                Role::Waiter(mut rx) => {
                    let _ = rx.wait_for(Option::is_some).await;
                    if let Some(result) = rx.borrow().clone() {
                        return result;
                    }
                    if self.engine.is_stopped() {
                        *lock(&self.cache) = None;
                        return Err(Box::new(not_sent()));
                    }
                }
            }
        }
    }

    /// Run the walk as the single-flight owner. The drop guard clears the slot and
    /// wakes waiters on every exit path, cancellation at an `.await` included.
    async fn run_owned_sample(
        self: &Arc<Self>,
        tx: watch::Sender<Option<SampleResult>>,
    ) -> SampleResult {
        struct InflightGuard<'a> {
            inflight: &'a Mutex<Option<watch::Receiver<Option<SampleResult>>>>,
        }
        impl Drop for InflightGuard<'_> {
            fn drop(&mut self) {
                *self
                    .inflight
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
            }
        }
        let _guard = InflightGuard {
            inflight: &self.inflight,
        };

        let result = self.sample().await;
        let _ = tx.send(Some(result.clone()));
        result
    }

    /// Sample in two stages: ask the actor for live targets, then run the blocking
    /// sysinfo walk in `spawn_blocking`; a gone engine or panicked walk clears the
    /// cache and returns its failure.
    async fn sample(self: &Arc<Self>) -> SampleResult {
        let targets = match self.engine.resource_targets().await {
            Ok(targets) => targets,
            Err(unanswered) => {
                *lock(&self.cache) = None;
                return Err(Box::new(Answer::from(unanswered)));
            }
        };

        self.collect_count.fetch_add(1, Ordering::SeqCst);
        let collector = Arc::clone(&self.collector);
        #[cfg(test)]
        let walk_panics = self.walk_panics.load(Ordering::SeqCst);
        let sampled = tokio::task::spawn_blocking(move || {
            #[cfg(test)]
            assert!(!walk_panics, "the sysinfo walk was told to panic");
            lock(&collector).sample(&targets)
        })
        .await;

        match sampled {
            // `was_baseline` is a TUI-only marker (the `~` in
            // `render_resource_monitor`); the web has no indicator, so it is discarded.
            Ok((rows, _was_baseline)) => {
                let rows = ResourceStatsView::from_stats(rows);
                *lock(&self.cache) = Some(Cached {
                    at: Instant::now(),
                    rows: rows.clone(),
                });
                Ok(rows)
            }
            Err(join_err) => {
                *lock(&self.cache) = None;
                Err(Box::new(task_failed("read the resource usage", &join_err)))
            }
        }
    }

    /// Total sysinfo walks run (test instrumentation).
    #[cfg(test)]
    pub(crate) fn collect_count(&self) -> usize {
        self.collect_count.load(Ordering::SeqCst)
    }
}

/// The resource-monitor read route, behind the same single-tenant auth layer as
/// every other API route: any client it lets in can read every agent's process stats.
pub fn routes() -> Router<AppState> {
    Router::new().route("/api/v1/resources", get(get_resources))
}

async fn get_resources(State(state): State<AppState>) -> Response {
    resources_response(&state.resources).await
}

async fn resources_response(resources: &Arc<ResourceService>) -> Response {
    match resources.get().await {
        Ok(rows) => Json(ResourcesResponseBody { rows }).into_response(),
        Err(answer) => (*answer).into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::test_engine_handle;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;

    async fn body_json(resp: axum::response::Response) -> serde_json::Value {
        let bytes = axum::body::to_bytes(resp.into_body(), 1024 * 1024)
            .await
            .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[tokio::test]
    async fn get_resources_returns_dux_and_total_rows() {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let router = crate::server::router(test_engine_handle(tmp.path()));

        let resp = router
            .oneshot(
                Request::builder()
                    .uri("/api/v1/resources")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        let json = body_json(resp).await;
        let rows = json["rows"].as_array().expect("rows array");
        // No agents or terminals are running, so the sample is exactly the two
        // synthetic rows. An empty Task Manager still reports dux itself.
        let kinds: Vec<&str> = rows.iter().map(|r| r["kind"].as_str().unwrap()).collect();
        assert_eq!(kinds, vec!["dux", "total"]);

        let dux = &rows[0];
        assert!(dux["id"].is_null(), "the dux row has no spine id");
        assert!(dux["pid"].as_u64().unwrap() > 0);
        assert!(
            dux["rss_bytes"].as_u64().unwrap() > 0,
            "the dux row must report real memory"
        );
        assert!(rows[1]["id"].is_null(), "the total row has no spine id");
    }

    #[tokio::test]
    async fn get_resources_503_when_engine_gone() {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let handle = test_engine_handle(tmp.path());
        let router = crate::server::router(handle.clone());
        // Stop the actor loop: the handle's round-trip now fails, which must read
        // as "engine unavailable" rather than an empty resource list.
        handle.shutdown().await;

        let resp = router
            .oneshot(
                Request::builder()
                    .uri("/api/v1/resources")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(resp.headers()[dux_core::answer::REASON_HEADER], "not-sent");
    }

    /// Even with a sample cached from before, stopping the engine makes
    /// `/api/v1/resources` answer 503 `not-sent` rather than serve old data,
    /// both while the cache is still within its TTL and once it has expired.
    #[tokio::test]
    async fn get_resources_answers_503_when_engine_stops_even_with_cached_sample() {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let handle = test_engine_handle(tmp.path());
        let router = crate::server::router(handle.clone());

        let warm = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/resources")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(warm.status(), StatusCode::OK);

        handle.shutdown().await;

        let within_ttl = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/resources")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(within_ttl.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            within_ttl.headers()[dux_core::answer::REASON_HEADER],
            "not-sent"
        );
        let json = body_json(within_ttl).await;
        assert_eq!(json["error"], "not-sent");

        tokio::time::sleep(CACHE_TTL + Duration::from_millis(100)).await;
        let past_ttl = router
            .oneshot(
                Request::builder()
                    .uri("/api/v1/resources")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(past_ttl.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            past_ttl.headers()[dux_core::answer::REASON_HEADER],
            "not-sent"
        );
        let json = body_json(past_ttl).await;
        assert_eq!(json["error"], "not-sent");
    }

    /// When a cached sample expires and the engine takes the next target query
    /// without answering, `/api/v1/resources` answers 503 `no-answer` rather
    /// than serving the expired sample.
    #[tokio::test]
    async fn get_resources_answers_no_answer_when_refresh_drops_instead_of_stale_cache() {
        use std::sync::atomic::AtomicBool;
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let drop_next = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&drop_next);
        let handle =
            crate::engine_actor::passing_through(test_engine_handle(tmp.path()), move |_| {
                if flag.load(Ordering::SeqCst) {
                    crate::engine_actor::Pass::Drop
                } else {
                    crate::engine_actor::Pass::Forward
                }
            });
        let router = crate::server::router(handle);

        let warm = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/v1/resources")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(warm.status(), StatusCode::OK);

        drop_next.store(true, Ordering::SeqCst);
        tokio::time::sleep(CACHE_TTL + Duration::from_millis(100)).await;

        let resp = router
            .oneshot(
                Request::builder()
                    .uri("/api/v1/resources")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(resp.headers()[dux_core::answer::REASON_HEADER], "no-answer");
        let json = body_json(resp).await;
        assert_eq!(json["error"], "no-answer");
    }

    #[tokio::test]
    async fn a_sample_that_failed_with_the_engine_answering_is_a_failure_not_an_unsent_request() {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let svc = ResourceService::new(test_engine_handle(tmp.path()));
        svc.walk_panics.store(true, Ordering::SeqCst);

        let resp = resources_response(&svc).await;
        assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(
            resp.headers()[dux_core::answer::REASON_HEADER],
            "failed",
            "the engine answered, so the request was handed to it"
        );
        let json = body_json(resp).await;
        let message = json["message"].as_str().expect("a message");
        assert!(
            message.starts_with("dux could not read the resource usage"),
            "{message}"
        );
        assert!(!message.contains("hand the request"), "{message}");
    }

    #[tokio::test]
    async fn concurrent_resource_requests_collapse_to_one_collection() {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let svc = ResourceService::new(test_engine_handle(tmp.path()));

        // Many browsers hitting a cold cache at once must not each walk the
        // process table.
        let mut tasks = Vec::new();
        for _ in 0..16 {
            let svc = Arc::clone(&svc);
            tasks.push(tokio::spawn(async move { svc.get().await.is_ok() }));
        }
        for t in tasks {
            assert!(t.await.unwrap(), "every concurrent GET should be served");
        }
        assert_eq!(
            svc.collect_count(),
            1,
            "concurrent GETs on a cold cache must collapse to exactly one sysinfo walk"
        );
    }

    #[tokio::test]
    async fn resource_cache_serves_within_ttl() {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let svc = ResourceService::new(test_engine_handle(tmp.path()));

        assert!(svc.get().await.is_ok());
        let after_first = svc.collect_count();
        assert_eq!(after_first, 1);

        // Sequential GETs inside the TTL window are served from the cache.
        assert!(svc.get().await.is_ok());
        assert!(svc.get().await.is_ok());
        assert_eq!(
            svc.collect_count(),
            after_first,
            "GETs within the TTL must be served from cache, not re-walk the process table"
        );
    }

    #[tokio::test]
    async fn resource_sample_walks_again_once_the_ttl_expires() {
        let tmp = dux_core::test_scratch::ScratchDir::new();
        let svc = ResourceService::new(test_engine_handle(tmp.path()));

        assert!(svc.get().await.is_ok());
        assert_eq!(svc.collect_count(), 1);

        tokio::time::sleep(CACHE_TTL + Duration::from_millis(100)).await;
        assert!(svc.get().await.is_ok());
        assert_eq!(
            svc.collect_count(),
            2,
            "a stale cache entry must trigger a fresh walk"
        );
    }
}
