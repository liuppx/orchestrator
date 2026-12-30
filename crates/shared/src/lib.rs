//! Common configuration, local state and the versioned Backend–Hub contract.
pub mod config;
pub mod process;
pub mod protocol;
pub mod state;
use chrono::{DateTime, Utc};
use serde_json::Value as V;
use sha2::{Digest, Sha256};
use uuid::Uuid;

#[derive(Debug, thiserror::Error)]
#[error("{0}: {1}")]
pub struct Error(pub u16, pub &'static str);
type Result<T> = std::result::Result<T, Error>;

pub fn id() -> String {
    Uuid::new_v4().to_string()
}
pub fn digest(x: impl AsRef<[u8]>) -> String {
    hex::encode(Sha256::digest(x))
}
pub fn text(v: &V) -> &str {
    v.as_str().unwrap_or_default()
}
pub fn list(v: &V) -> &[V] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}
pub fn select(v: &V, keys: &str) -> V {
    V::Object(
        keys.split_whitespace()
            .filter_map(|k| v.get(k).map(|x| (k.to_owned(), x.clone())))
            .collect(),
    )
}
pub fn date(v: &V) -> Result<DateTime<Utc>> {
    text(v).parse().map_err(|_| Error(422, "invalid timestamp"))
}
pub fn valid_id(s: &str) -> bool {
    (1..=128).contains(&s.len())
        && s.as_bytes()[0].is_ascii_alphanumeric()
        && s.bytes()
            .all(|x| x.is_ascii_alphanumeric() || b"_.:-".contains(&x))
}
pub fn secure_origin(url: &str) -> bool {
    !url.contains(['?', '#']) && secure_url(url)
}
pub fn secure_url(url: &str) -> bool {
    reqwest::Url::parse(url).is_ok_and(|u| {
        u.username().is_empty()
            && u.password().is_none()
            && (u.scheme() == "https"
                || u.scheme() == "http"
                    && matches!(u.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")))
    })
}

pub async fn shutdown() {
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        .expect("signal handler");
    tokio::select! {_=tokio::signal::ctrl_c()=>{},_=term.recv()=>{}}
}
