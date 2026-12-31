//! What the server answers while it starts: the probes from the moment it listens, and a
//! 503 everywhere else until migrations have run and the app is built. A liveness probe
//! that waited for migrations could kill a server mid-migration.

use std::sync::Arc;

use arc_swap::ArcSwapOption;
use axum::Router;
use axum::extract::Request;
use axum::http::HeaderValue;
use tower::ServiceExt;
use tower::service_fn;

use crate::ApiError;
use crate::health::{self, Health};
use crate::preview::{self, LivePreviewConfig};

pub struct Switch {
    health: Arc<Health>,
    hsts: bool,
    site: Option<HeaderValue>,
    app: Arc<ArcSwapOption<Router>>,
}

impl Switch {
    /// `hsts` when the public URL is https, as the app sets it. `live_preview`'s site
    /// origin gets CORS on the starting answer, as it does on the app's.
    pub fn new(health: Arc<Health>, hsts: bool, live_preview: &LivePreviewConfig) -> Switch {
        Switch {
            health,
            hsts,
            site: preview::site_origin(live_preview),
            app: Arc::new(ArcSwapOption::empty()),
        }
    }

    /// `/healthz` and `/readyz`, then the app once `ready` has it, or a 503 until then. The
    /// app is forwarded as it is: it carries its own request ID and security headers.
    pub fn router(&self) -> Router {
        let busy = || async {
            ApiError::Busy {
                detail: "The server is starting up.".into(),
                retry_after: 5,
            }
        };
        let own = crate::identified(
            health::router(self.health.clone()).fallback(busy).layer(
                axum::middleware::from_fn_with_state(self.site.clone(), preview::cors_any),
            ),
            self.hsts,
        );
        let app = self.app.clone();
        Router::new().fallback_service(service_fn(move |req: Request| {
            let target = match app.load_full() {
                Some(app) if !matches!(req.uri().path(), "/healthz" | "/readyz") => {
                    Router::clone(&app)
                }
                _ => own.clone(),
            };
            target.oneshot(req)
        }))
    }

    /// Serves `app` from now on, and marks startup done.
    pub fn ready(&self, app: Router) {
        self.app.store(Some(Arc::new(app)));
        self.health.finish_starting();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{Body, Bytes};
    use axum::http::{HeaderMap, StatusCode, header};
    use axum::routing::get;
    use http_body_util::BodyExt;
    use sqlx::postgres::PgConnectOptions;

    /// A Health whose database is a closed port, so its checks fail fast.
    fn switch() -> Switch {
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = closed.local_addr().unwrap().port();
        drop(closed);
        Switch::new(
            Health::new(PgConnectOptions::new().host("127.0.0.1").port(port)),
            false,
            &LivePreviewConfig::default(),
        )
    }

    fn site_switch() -> Switch {
        let mut s = switch();
        s.site = Some(HeaderValue::from_static("https://site.example"));
        s
    }

    async fn from_origin(router: &Router, method: &str, origin: &str) -> (StatusCode, HeaderMap) {
        let req = Request::builder()
            .method(method)
            .uri("/api/x/1/live-preview")
            .header(header::ORIGIN, origin)
            .body(Body::empty())
            .unwrap();
        let (parts, _) = router.clone().oneshot(req).await.unwrap().into_parts();
        (parts.status, parts.headers)
    }

    #[tokio::test]
    async fn the_starting_503_names_the_site_origin_and_exposes_retry_after() {
        let router = site_switch().router();
        let (status, headers) = from_origin(&router, "POST", "https://site.example").await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            headers[header::ACCESS_CONTROL_ALLOW_ORIGIN],
            "https://site.example"
        );
        assert_eq!(
            headers[header::ACCESS_CONTROL_EXPOSE_HEADERS],
            "retry-after"
        );
        assert_eq!(headers[header::RETRY_AFTER], "5");
        assert!(!headers.contains_key(header::ACCESS_CONTROL_ALLOW_CREDENTIALS));
    }

    #[tokio::test]
    async fn the_starting_503_gives_another_origin_no_cors() {
        let router = site_switch().router();
        let (status, headers) = from_origin(&router, "POST", "https://evil.example").await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert!(!headers.contains_key(header::ACCESS_CONTROL_ALLOW_ORIGIN));
        assert!(!headers.contains_key(header::ACCESS_CONTROL_EXPOSE_HEADERS));
    }

    #[tokio::test]
    async fn a_preflight_from_the_site_is_answered_while_starting() {
        let router = site_switch().router();
        let (status, headers) = from_origin(&router, "OPTIONS", "https://site.example").await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        assert_eq!(
            headers[header::ACCESS_CONTROL_ALLOW_ORIGIN],
            "https://site.example"
        );
        assert_eq!(headers[header::ACCESS_CONTROL_ALLOW_METHODS], "POST");
    }

    fn app() -> Router {
        Router::new().route("/api/x", get(|| async { "app" }))
    }

    async fn call(router: &Router, uri: &str) -> (StatusCode, HeaderMap, Bytes) {
        let req = Request::builder().uri(uri).body(Body::empty()).unwrap();
        let (parts, body) = router.clone().oneshot(req).await.unwrap().into_parts();
        let body = body.collect().await.unwrap().to_bytes();
        (parts.status, parts.headers, body)
    }

    fn json_of(body: &Bytes) -> serde_json::Value {
        serde_json::from_slice(body).unwrap()
    }

    #[tokio::test]
    async fn before_ready_everything_but_health_is_503_starting() {
        let s = switch();
        let router = s.router();
        let (status, headers, body) = call(&router, "/api/x").await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(headers[header::RETRY_AFTER], "5");
        assert!(headers.contains_key("x-request-id"));
        assert_eq!(headers["x-content-type-options"], "nosniff");
        assert_eq!(json_of(&body)["detail"], "The server is starting up.");
        assert_eq!(call(&router, "/healthz").await.0, StatusCode::OK);
        let (status, _, body) = call(&router, "/readyz").await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(json_of(&body)["checks"]["starting"], "starting");
    }

    #[tokio::test]
    async fn healthz_through_the_switch_has_the_apps_headers() {
        let s = switch();
        let (status, headers, _) = call(&s.router(), "/healthz").await;
        assert_eq!(status, StatusCode::OK);
        assert!(headers.contains_key("x-request-id"));
        assert_eq!(headers["x-content-type-options"], "nosniff");
    }

    #[tokio::test]
    async fn after_ready_requests_reach_the_app() {
        let s = switch();
        let router = s.router();
        s.ready(app());
        let (status, _, body) = call(&router, "/api/x").await;
        assert_eq!((status, &body[..]), (StatusCode::OK, &b"app"[..]));
        assert_eq!(call(&router, "/healthz").await.0, StatusCode::OK);
        let (_, _, body) = call(&router, "/readyz").await;
        assert_eq!(json_of(&body)["checks"]["starting"], "ok");
    }

    /// The binary answers the probes here, not through the route table's copy
    /// (`routes::probe_routes`, which `router_with` mounts for tests and embedders), so the
    /// two could drift. Both wrap `health::router`; this pins the Switch's paths and methods
    /// to the table's probe rows, and its statuses to that router's, before and after `ready`.
    #[tokio::test]
    async fn the_probes_answer_as_the_route_table_says() {
        use axum::http::Method;
        let rows = crate::routes::probe_routes(Router::new()).1;
        let mut paths: Vec<_> = rows.iter().map(|r| r.path).collect();
        paths.dedup();
        assert_eq!(
            paths,
            ["/healthz", "/readyz"],
            "the paths `router` keeps for itself"
        );
        let s = switch();
        let router = s.router();
        let direct = health::router(s.health.clone());
        let status = |router: &Router, method: &Method, path: &str| {
            let req = Request::builder()
                .method(method.clone())
                .uri(path)
                .body(Body::empty())
                .unwrap();
            let router = router.clone();
            async move { router.oneshot(req).await.unwrap().status() }
        };
        for ready in [false, true] {
            if ready {
                s.ready(app());
            }
            for path in &paths {
                for method in [
                    Method::GET,
                    Method::HEAD,
                    Method::POST,
                    Method::PUT,
                    Method::PATCH,
                    Method::DELETE,
                    Method::OPTIONS,
                ] {
                    let listed = rows.iter().any(|r| r.path == *path && r.method == method);
                    let got = status(&router, &method, path).await;
                    if listed {
                        assert_ne!(got, StatusCode::METHOD_NOT_ALLOWED, "{method} {path}");
                        let want = status(&direct, &method, path).await;
                        assert_eq!(got, want, "{method} {path}, ready: {ready}");
                    } else {
                        assert_eq!(got, StatusCode::METHOD_NOT_ALLOWED, "{method} {path}");
                    }
                }
            }
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn requests_racing_the_swap_see_one_or_the_other() {
        let s = Arc::new(switch());
        let router = s.router();
        let calls: Vec<_> = (0..500)
            .map(|i| {
                let router = router.clone();
                let s = s.clone();
                tokio::spawn(async move {
                    if i == 250 {
                        s.ready(app());
                    }
                    let (status, _, body) = call(&router, "/api/x").await;
                    (status, body)
                })
            })
            .collect();
        let all = tokio::time::timeout(
            std::time::Duration::from_secs(30),
            futures_util::future::join_all(calls),
        )
        .await
        .expect("a request hung");
        for answer in all {
            let (status, body) = answer.unwrap();
            match status {
                StatusCode::OK => assert_eq!(&body[..], b"app"),
                StatusCode::SERVICE_UNAVAILABLE => {
                    assert_eq!(json_of(&body)["detail"], "The server is starting up.")
                }
                other => panic!("{other}: {body:?}"),
            }
        }
        // After the swap, only the app answers.
        assert_eq!(call(&router, "/api/x").await.0, StatusCode::OK);
    }
}
