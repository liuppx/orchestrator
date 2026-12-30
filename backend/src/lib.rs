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
    sync::{Arc, LazyLock},
};
use uuid::Uuid;

mod auth;
mod catalog;
pub mod db;
mod hubs;
pub mod machine;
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
impl IntoResponse for Error {
    fn into_response(self) -> Response {
        (
            StatusCode::from_u16(self.0).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            Json(json!({"detail":self.1,"message":self.1,"code":1})),
        )
            .into_response()
    }
}
fn response(v: V) -> Response {
    Json(v).into_response()
}
fn ok(v: V) -> Response {
    response(json!({"code":200,"message":"success","data":v}))
}
fn id() -> String {
    Uuid::new_v4().to_string()
}
fn random(n: usize) -> String {
    let mut b = vec![0; n];
    rand::rngs::OsRng.fill_bytes(&mut b);
    B64.encode(b)
}
fn digest(x: impl AsRef<[u8]>) -> String {
    hex::encode(Sha256::digest(x))
}
fn text(v: &V) -> &str {
    v.as_str().unwrap_or_default()
}
fn list(v: &V) -> &[V] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}
fn select(v: &V, keys: &str) -> V {
    V::Object(
        keys.split_whitespace()
            .filter_map(|k| v.get(k).map(|x| (k.to_owned(), x.clone())))
            .collect(),
    )
}
fn date(v: &V) -> Result<DateTime<Utc>> {
    text(v).parse().map_err(|_| err(422, "invalid timestamp"))
}
fn valid_id(s: &str) -> bool {
    (1..=128).contains(&s.len())
        && s.as_bytes()[0].is_ascii_alphanumeric()
        && s.bytes()
            .all(|x| x.is_ascii_alphanumeric() || b"_.:-".contains(&x))
}
fn constant(a: &str, b: &str) -> bool {
    use subtle::ConstantTimeEq;
    bool::from(a.as_bytes().ct_eq(b.as_bytes()))
}
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(".{}.tmp", id()));
    let mut f = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&tmp)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    fs::rename(tmp, path)
}

fn check_storage(vars: &HashMap<String, String>, root: &Path, hub: bool) -> anyhow::Result<()> {
    let get = |k: &str| vars.get(k).map(String::as_str).unwrap_or("");
    if !hub {
        anyhow::ensure!(
            !get("HUB_DATABASE_URL").is_empty(),
            "HUB_DATABASE_URL is required"
        );
        let secret = get("HUB_SESSION_SECRET").trim();
        anyhow::ensure!(
            !secret.is_empty() && secret != "change-me-control-plane-session-secret",
            "set a stable HUB_SESSION_SECRET"
        );
    }
    anyhow::ensure!(
        get("HUB_REPO_ROOT").is_empty(),
        "unset HUB_REPO_ROOT for versioned packages"
    );
    for key in [
        "HUB_RUNTIME_DIR",
        "HUB_INSTANCES_ROOT",
        "HUB_CLIENT_STATE_DB",
        "HUB_CREDENTIAL_FILE",
        "HUB_OPERATIONS_FILE",
        "HUB_OPENCLAW_STATE_FILE",
        "HUB_OPENCLAW_INSTANCES_ROOT",
        "HUB_OPENCLAW_SECRET_STORE_DIR",
        "HUB_SECRET_STORE_DIR",
        "HUB_APPLICATIONS_DIR",
        "HUB_APPLICATION_CONFIG_DIR",
    ] {
        let value = get(key);
        if value.is_empty() && !matches!(key, "HUB_RUNTIME_DIR" | "HUB_INSTANCES_ROOT") {
            continue;
        }
        let path = Path::new(value);
        let parent = path.ancestors().find(|p| p.exists()).unwrap_or(path);
        anyhow::ensure!(
            path.is_absolute()
                && !value.contains(['\n', '\r'])
                && !path
                    .components()
                    .any(|p| p == std::path::Component::ParentDir)
                && !parent.canonicalize()?.starts_with(root),
            "{key} must be an absolute path outside the release"
        );
    }
    Ok(())
}

#[derive(Clone)]
pub struct App {
    vars: Arc<HashMap<String, String>>,
    pool: Option<PgPool>,
    http: reqwest::Client,
    root: PathBuf,
}
impl App {
    pub fn load() -> anyhow::Result<Self> {
        Self::load_config(None)
    }
    /// Production scripts use the same dotenv parser as the running process.
    /// Validate persistence before stopping the old release or starting a new one.
    pub fn check_release(hub: bool) -> anyhow::Result<Self> {
        Self::load_config(Some(hub))
    }
    fn load_config(release: Option<bool>) -> anyhow::Result<Self> {
        let cwd = env::current_dir()?;
        let root = if cwd.join("backend").is_dir() {
            cwd
        } else {
            cwd.parent().unwrap_or(&cwd).to_owned()
        };
        let path = root.join("backend/.env");
        let mut vars = HashMap::new();
        if path.exists() {
            for item in dotenvy::from_path_iter(&path)? {
                let (k, v) = item.map_err(|_| anyhow::anyhow!("invalid backend/.env"))?;
                vars.insert(k, v);
            }
        }
        vars.extend(env::vars().filter(|(k, _)| {
            ["HUB_", "IDENTITY_", "NODE_", "ROUTER_", "YEYING_"]
                .iter()
                .any(|p| k.starts_with(p))
        }));
        if let Some(hub) = release {
            anyhow::ensure!(path.is_file(), "backend/.env is required");
            check_storage(&vars, &root, hub)?;
        }
        Self::new(vars, root)
    }
    pub fn new(mut vars: HashMap<String, String>, root: PathBuf) -> anyhow::Result<Self> {
        let root = vars
            .get("HUB_REPO_ROOT")
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or(root);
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
            vars.remove("HUB_ENROLLMENT_ADMINS");
        }
        for k in [
            "HUB_MACHINE_OPERATORS",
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
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(15))
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        Ok(Self {
            vars: Arc::new(vars),
            pool,
            http,
            root,
        })
    }
    pub fn get<'a>(&'a self, key: &str, default: &'a str) -> &'a str {
        self.vars
            .get(key)
            .map(String::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(default)
    }
    fn num(&self, key: &str, default: i64) -> i64 {
        self.get(key, "").parse().unwrap_or(default)
    }
    fn map(&self, key: &str) -> V {
        serde_json::from_str(self.get(key, "{}")).unwrap_or(V::Null)
    }
    fn path(&self, key: &str, default: &str) -> PathBuf {
        self.root.join(self.get(key, default))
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
    pub fn runtime(&self) -> PathBuf {
        self.path("HUB_RUNTIME_DIR", "runtime/control-plane")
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
}
fn secure_origin(url: &str) -> bool {
    !url.contains(['?', '#']) && secure_url(url)
}
fn secure_url(url: &str) -> bool {
    reqwest::Url::parse(url).is_ok_and(|u| {
        u.username().is_empty()
            && u.password().is_none()
            && (u.scheme() == "https"
                || u.scheme() == "http"
                    && matches!(u.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")))
    })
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
        router = router.route(path, methods);
    }
    router.with_state(app)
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
    let path = matched.as_str().replace("/public/robot", "/public/agent");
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
    let mut resp = match parts.as_slice() {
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
                ["machine-enrollments", ..] => hubs::enrollment::console(&req, p, wallet).await?,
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
    resp.headers_mut()
        .insert("cache-control", "no-store".parse().unwrap());
    Ok(resp)
}
pub async fn shutdown() {
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .expect("signal handler");
    tokio::select! {_=tokio::signal::ctrl_c()=>{},_=term.recv()=>{}}
}

#[cfg(test)]
mod tests;
