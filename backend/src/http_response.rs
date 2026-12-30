//! Apply the v1 envelope to application errors and Axum rejections alike.
use super::*;
use axum::{Extension, extract, middleware::Next};

#[derive(Clone)]
struct ErrorMessage(String);

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        let status = StatusCode::from_u16(self.0).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        (status, Extension(ErrorMessage(self.1))).into_response()
    }
}

fn error_code(status: StatusCode) -> &'static str {
    match status.as_u16() {
        401 => "UNAUTHORIZED",
        403 => "FORBIDDEN",
        404 => "NOT_FOUND",
        405 => "METHOD_NOT_ALLOWED",
        408 | 504 => "TIMEOUT",
        409 => "CONFLICT",
        429 => "TOO_MANY_REQUESTS",
        400..=499 => "INVALID_ARGUMENT",
        502 | 503 => "SERVICE_UNAVAILABLE",
        _ => "INTERNAL_ERROR",
    }
}

pub(super) async fn normalize(request: extract::Request, next: Next) -> Response {
    let request_id = id();
    let mut res = next.run(request).await;
    let status = res.status();
    if status.is_client_error() || status.is_server_error() {
        let message = res
            .extensions_mut()
            .remove::<ErrorMessage>()
            .map(|value| value.0)
            .unwrap_or_else(|| {
                status
                    .canonical_reason()
                    .unwrap_or("request failed")
                    .to_owned()
            });
        // Keep numeric code and detail for callers of the existing v1 API.
        let mut error = (
            status,
            Json(json!({
                "code": 1, "error_code": error_code(status), "request_id": request_id,
                "message": message, "detail": message
            })),
        )
            .into_response();
        for name in ["allow", "retry-after", "www-authenticate"] {
            if let Some(value) = res.headers_mut().remove(name) {
                error.headers_mut().insert(name, value);
            }
        }
        res = error;
    }
    res.headers_mut()
        .insert("x-request-id", request_id.parse().unwrap());
    res.headers_mut()
        .insert("cache-control", "no-store".parse().unwrap());
    res
}
