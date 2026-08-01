use bytes::Bytes;
use http_body_util::Full;
use hyper::header::CONTENT_TYPE;
use hyper::{Response, StatusCode};

use crate::metrics::Metrics;

use super::server::response;

pub(super) fn health(metrics: &Metrics) -> Response<Full<Bytes>> {
    match serde_json::to_vec(&metrics.snapshot()) {
        Ok(body) => response(
            StatusCode::OK,
            Some((CONTENT_TYPE, "application/json")),
            Bytes::from(body),
        ),
        Err(_error) => response(StatusCode::INTERNAL_SERVER_ERROR, None, Bytes::new()),
    }
}
