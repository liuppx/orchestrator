use axum::{
    Json, Router,
    body::Bytes,
    extract::{MatchedPath, Query, State},
    http::{HeaderMap, Method, StatusCode, Uri},
    response::{IntoResponse, Response},
    routing::{MethodFilter, MethodRouter, get},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use chrono::{DateTime, Duration, Utc};
pub use orchestrator_shared::shutdown;
use orchestrator_shared::{
    config::{Service, Settings, load_config},
    date, digest, id, list, protocol, secure_origin, secure_url, select,
    state::write_private,
    text, valid_id,
};
use rand::RngCore;
use serde_json::{Value as V, json};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, query as q, query_scalar as scalar};
use std::{
    collections::HashMap,
    env, fs,
    io::Write,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::LazyLock,
};
use uuid::Uuid;

mod auth;
mod catalog;
pub mod db;
mod http_response;
pub use hubs::incidents::{deliver_alert, evaluate_alerts, start_alert_monitor};
mod hubs;
mod tasks;
pub mod workers;
mod workspaces;

#[derive(Debug, thiserror::Error)]
#[error("{0}: {1}")]
struct Error(u16, String);
type Result<T> = std::result::Result<T, Error>;
fn err(status: u16, message: &str) -> Error {
    Error(status, message.into())
}
fn check(ok: bool, status: u16, msg: &str) -> Result<()> {
    if ok { Ok(()) } else { Err(err(status, msg)) }
}
impl From<orchestrator_shared::Error> for Error {
    fn from(error: orchestrator_shared::Error) -> Self {
        err(error.0, error.1)
    }
}
impl From<sqlx::Error> for Error {
    fn from(e: sqlx::Error) -> Self {
        match e {
            sqlx::Error::RowNotFound => err(404, "resource not found"),
            sqlx::Error::Database(d) if d.is_unique_violation() => err(409, "conflicting update"),
            _ => {
                eprintln!(
                    "database error: {:?}",
                    e.as_database_error().and_then(|d| d.code())
                );
                err(503, "database unavailable or schema not migrated")
            }
        }
    }
}
fn response(v: V) -> Response {
    Json(v).into_response()
}
fn ok(v: V) -> Response {
    response(json!({"code":200,"message":"success","data":v}))
}
fn random(n: usize) -> String {
    let mut b = vec![0; n];
    rand::rngs::OsRng.fill_bytes(&mut b);
    B64.encode(b)
}
fn constant(a: &str, b: &str) -> bool {
    use subtle::ConstantTimeEq;
    bool::from(a.as_bytes().ct_eq(b.as_bytes()))
}
#[derive(Clone)]
pub struct App {
    settings: Settings,
    pool: Option<PgPool>,
}

impl std::ops::Deref for App {
    type Target = Settings;
    fn deref(&self) -> &Settings {
        &self.settings
    }
}

impl App {
    /// Whether this process is configured to use PostgreSQL as its authoritative store.
    pub fn database_configured(&self) -> bool {
        self.pool.is_some()
    }

    pub fn load() -> anyhow::Result<Self> {
        let (vars, root) = load_config(None)?;
        Self::new(vars, root)
    }
    pub fn check_release() -> anyhow::Result<Self> {
        let (vars, root) = load_config(Some(Service::Backend))?;
        Self::new(vars, root)
    }
    pub fn new(mut vars: HashMap<String, String>, root: PathBuf) -> anyhow::Result<Self> {
        let pool = vars
            .get("HUB_DATABASE_URL")
            .filter(|s| !s.is_empty())
            .map(|url| {
                sqlx::postgres::PgPoolOptions::new()
                    .acquire_timeout(std::time::Duration::from_secs(5))
                    .connect_lazy(&url.replacen("postgresql+psycopg:", "postgresql:", 1))
            })
            .transpose()?;
        if vars
            .get("HUB_SESSION_SECRET")
            .is_none_or(|s| s.trim().is_empty() || s == "change-me-control-plane-session-secret")
        {
            vars.insert("HUB_SESSION_SECRET".into(), random(48));
            vars.remove("HUB_MACHINE_OPERATORS");
            vars.remove("HUB_MACHINE_ADOPTERS");
            vars.remove("HUB_ENROLLMENT_ADMINS");
        }
        for k in [
            "HUB_MACHINE_OPERATORS",
            "HUB_MACHINE_ADOPTERS",
            "HUB_COMMAND_ENCRYPTION_KEYS",
            "HUB_RUNTIME_NODE_TOKENS",
        ] {
            if let Some(v) = vars.get(k).filter(|v| !v.is_empty()) {
                anyhow::ensure!(
                    serde_json::from_str::<V>(v).is_ok_and(|v| v.is_object()),
                    "invalid {k}"
                );
            }
        }
        if let Some(value) = vars
            .get("HUB_MACHINE_INITIAL_NAMES")
            .filter(|s| !s.is_empty())
        {
            hubs::names::validate_initial(&serde_json::from_str(value)?)?;
        }
        if let Some(value) = vars
            .get("HUB_MACHINE_INITIAL_PROFILES")
            .filter(|s| !s.is_empty())
        {
            hubs::profiles::validate_initial(&serde_json::from_str(value)?)?;
        }
        if let Some(value) = vars
            .get("HUB_CREDENTIAL_AUTO_ROTATION")
            .filter(|s| !s.is_empty())
        {
            let policy: HashMap<String, String> = serde_json::from_str(value)
                .map_err(|_| anyhow::anyhow!("invalid HUB_CREDENTIAL_AUTO_ROTATION"))?;
            anyhow::ensure!(
                policy.iter().all(|(hub, cid)| valid_id(hub)
                    && Uuid::parse_str(cid).is_ok_and(|id| id.to_string() == *cid)),
                "invalid HUB_CREDENTIAL_AUTO_ROTATION"
            );
        }
        hubs::alerts::validate_thresholds(&vars)?;
        hubs::incidents::validate(&vars)?;
        if let Some(value) = vars.get("HUB_MACHINE_ADOPTERS").filter(|s| !s.is_empty()) {
            let adopters: HashMap<String, Vec<String>> = serde_json::from_str(value)
                .map_err(|_| anyhow::anyhow!("invalid HUB_MACHINE_ADOPTERS"))?;
            anyhow::ensure!(
                adopters.iter().all(|(hub, wallets)| {
                    valid_id(hub)
                        && wallets.iter().all(|wallet| {
                            wallet.len() == 42
                                && wallet.starts_with("0x")
                                && wallet[2..].bytes().all(|b| b.is_ascii_hexdigit())
                        })
                }),
                "invalid HUB_MACHINE_ADOPTERS"
            );
        }
        if let Some(value) = vars.get("HUB_ENROLLMENT_ADMINS").filter(|s| !s.is_empty()) {
            let admins = serde_json::from_str::<Vec<String>>(value)
                .map_err(|_| anyhow::anyhow!("invalid HUB_ENROLLMENT_ADMINS"))?;
            anyhow::ensure!(
                admins.iter().all(|w| w.len() == 42
                    && w.starts_with("0x")
                    && w[2..].bytes().all(|b| b.is_ascii_hexdigit())),
                "invalid enrollment wallet"
            );
        }
        Ok(Self {
            settings: Settings::new(vars, root)?,
            pool,
        })
    }
    pub async fn check_router(&self) -> anyhow::Result<()> {
        let key = self.get("ROUTER_API_KEY", "");
        anyhow::ensure!(!key.is_empty(), "ROUTER_API_KEY is not configured");
        let base = self
            .get("ROUTER_BASE_URL", "https://test-router.yeying.pub/v1")
            .trim_end_matches('/');
        anyhow::ensure!(secure_origin(base), "use HTTPS or loopback for Router");
        let response = self
            .http
            .get(format!("{base}/models"))
            .bearer_auth(key)
            .send()
            .await
            .map_err(|_| anyhow::anyhow!("Router request failed"))?;
        anyhow::ensure!(
            response.status().is_success(),
            "Router returned {}",
            response.status()
        );
        Ok(())
    }
    fn pg(&self) -> Result<&PgPool> {
        self.pool
            .as_ref()
            .ok_or_else(|| err(503, "请配置 HUB_DATABASE_URL 并执行数据库迁移"))
    }
    fn operators(&self, wallet: &str) -> Vec<String> {
        self.map("HUB_MACHINE_OPERATORS")
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(_, v)| list(v).iter().any(|w| text(w).eq_ignore_ascii_case(wallet)))
            .map(|(k, _)| k.clone())
            .collect()
    }
    fn adopters(&self, wallet: &str) -> Vec<String> {
        self.map("HUB_MACHINE_ADOPTERS")
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(_, v)| list(v).iter().any(|w| text(w).eq_ignore_ascii_case(wallet)))
            .map(|(k, _)| k.clone())
            .collect()
    }
}
struct Request {
    app: App,
    headers: HeaderMap,
    query: HashMap<String, String>,
    method: Method,
    body: V,
}
impl Request {
    fn header(&self, k: &str) -> &str {
        self.headers
            .get(k)
            .and_then(|s| s.to_str().ok())
            .unwrap_or("")
            .trim()
    }
    fn bearer(&self) -> &str {
        self.header("authorization")
            .strip_prefix("Bearer ")
            .unwrap_or("")
            .trim()
    }
    fn token(&self, key: &str) -> Result<()> {
        let expected = self.app.get(key, "").trim();
        check(
            !expected.is_empty() && !expected.starts_with("change-me-"),
            503,
            "token not configured",
        )?;
        let provided = if key == "HUB_INTERNAL_TOKEN" && self.bearer().is_empty() {
            self.header("token")
        } else {
            self.bearer()
        };
        check(constant(expected, provided), 401, "invalid token")
    }
    fn param(&self, k: &str, default: i64, min: i64, max: i64) -> Result<i64> {
        let n = self
            .query
            .get(k)
            .map(|x| x.parse::<i64>())
            .transpose()
            .map_err(|_| err(422, "invalid parameter"))?
            .unwrap_or(default);
        check((min..=max).contains(&n), 422, "parameter out of bounds")?;
        Ok(n)
    }
}
static API: LazyLock<V> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../docs/openapi/orchestrator.json")).unwrap()
});
static VALIDATORS: LazyLock<HashMap<String, jsonschema::Validator>> = LazyLock::new(|| {
    let mut out = HashMap::new();
    for path in API["paths"].as_object().unwrap().values() {
        for op in path.as_object().unwrap().values() {
            if let Some(name) = request_schema(op) {
                let schema = json!({"components":API["components"],"$ref":name});
                out.entry(name.to_owned()).or_insert_with(|| {
                    jsonschema::options()
                        .should_validate_formats(true)
                        .build(&schema)
                        .expect("invalid OpenAPI schema")
                });
            }
        }
    }
    out
});
fn request_schema(o: &V) -> Option<&str> {
    o["requestBody"]["content"]["application/json"]["schema"]["$ref"].as_str()
}
// matchit cannot combine a parameter and a suffix in a single segment.
// Route the segment, then require the exact action before dispatch.
const REVOKE_ROUTE: &str = "/api/v1/public/machine/enrollments/{id}";
const REVOKE_CONTRACT: &str = "/api/v1/public/machine/enrollments/{id}:revoke";
pub fn router(app: App) -> Router {
    let mut router = Router::new().route("/openapi.json", get(|| async { Json(&*API) }));
    for (path, entry) in API["paths"].as_object().unwrap() {
        let mut methods = MethodRouter::new();
        for verb in entry.as_object().unwrap().keys() {
            let filter =
                MethodFilter::try_from(verb.to_uppercase().parse::<Method>().unwrap()).unwrap();
            methods = methods.on(filter, dispatch);
        }
        if path.contains("/public/agent") {
            router = router.route(
                &path.replace("/public/agent", "/public/robot"),
                methods.clone(),
            );
        }
        router = router.route(
            if path == REVOKE_CONTRACT {
                REVOKE_ROUTE
            } else {
                path
            },
            methods,
        );
    }
    router
        .layer(axum::middleware::from_fn(http_response::normalize))
        .with_state(app)
}
async fn dispatch(
    State(app): State<App>,
    method: Method,
    uri: Uri,
    matched: MatchedPath,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
    bytes: Bytes,
) -> Result<Response> {
    // Axum routes HEAD to GET. Never execute passport callbacks on HEAD.
    let method = if method == Method::HEAD {
        let path = matched.as_str();
        check(!path.contains("/auth/passport/"), 405, "HEAD not supported")?;
        Method::GET
    } else {
        method
    };
    let path = if matched.as_str() == REVOKE_ROUTE {
        check(uri.path().ends_with(":revoke"), 404, "unknown action")?;
        REVOKE_CONTRACT.to_owned()
    } else {
        matched.as_str().replace("/public/robot", "/public/agent")
    };
    let contract = &API["paths"][&path][method.as_str().to_lowercase()];
    let body = if bytes.is_empty() {
        json!({})
    } else {
        serde_json::from_slice(&bytes).map_err(|_| err(422, "invalid JSON"))?
    };
    check(body.is_object(), 422, "expected JSON object")?;
    if let Some(schema) = request_schema(contract) {
        check(
            VALIDATORS[schema].is_valid(&body),
            422,
            "request violates API schema",
        )?;
    }
    let req = Request {
        app,
        method,
        headers,
        query,
        body,
    };
    let path = uri.path().replace("/public/robot", "/public/agent");
    let parts: Vec<_> = path.split('/').skip(3).collect();
    let a = &req.app;
    let resp = match parts.as_slice() {
        ["public", "health"] => response(json!({"ok":true,"service":"orchestrator"})),
        ["public", "ready"] => response(db::ready(a).await?),
        ["public", "version"] => response(
            json!({"name":"orchestrator","version":option_env!("ORCHESTRATOR_BACKEND_VERSION").unwrap_or(env!("CARGO_PKG_VERSION")),"runtime":"rust"}),
        ),
        ["public", "auth", p @ ..] => auth::handle(&req, p).await?,
        ["public", p @ ..] => {
            let session = auth::session(&req)?;
            let wallet = text(&session["wallet_id"]);
            match p {
                ["machine", "enrollments"] => hubs::enrollment::console(&req, None, wallet).await?,
                ["machine", "enrollments", action] => {
                    hubs::enrollment::console(
                        &req,
                        Some(
                            action
                                .strip_suffix(":revoke")
                                .ok_or_else(|| err(404, "unknown action"))?,
                        ),
                        wallet,
                    )
                    .await?
                }
                ["machine", "alerts"] => hubs::incidents::history(&req, wallet).await?,
                ["machines", ..] => hubs::machines(&req, p, wallet).await?,
                ["runtime", ..] | ["agent", "instances", ..] => {
                    catalog::handle(&req, p, wallet).await?
                }
                _ => workspaces::handle(&req, p, wallet).await?,
            }
        }
        ["internal", "hubs", hub, p @ ..] => hubs::handle(&req, hub, p).await?,
        ["internal", "runtime-nodes", p @ ..] => hubs::nodes(&req, p).await?,
        ["internal", "runtime", p @ ..] => {
            req.token("HUB_WORKER_TOKEN")?;
            catalog::internal(&req, p).await?
        }
        ["internal", p @ ..] => tasks::handle(&req, p).await?,
        _ => return Err(err(404, "not found")),
    };
    Ok(resp)
}
#[cfg(test)]
mod tests;
