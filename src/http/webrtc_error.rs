use bytes::Bytes;
use http_body_util::Full;
use hyper::{Response, StatusCode};

use super::server::response;
use super::webrtc::AnswerError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RequestError {
    Malformed,
    Oversized,
    UnsupportedContent,
    Conflict,
    Timeout,
    Incompatible,
    Upstream,
}

pub(super) const fn map_answer_error(error: AnswerError) -> RequestError {
    match error {
        AnswerError::ViewerConflict => RequestError::Conflict,
        AnswerError::IncompatibleH264 => RequestError::Incompatible,
        AnswerError::UpstreamProtocol => RequestError::Upstream,
    }
}

pub(super) fn error_response(error: RequestError) -> Response<Full<Bytes>> {
    let status = match error {
        RequestError::Malformed => StatusCode::BAD_REQUEST,
        RequestError::Oversized => StatusCode::PAYLOAD_TOO_LARGE,
        RequestError::UnsupportedContent => StatusCode::UNSUPPORTED_MEDIA_TYPE,
        RequestError::Conflict => StatusCode::CONFLICT,
        RequestError::Timeout => StatusCode::GATEWAY_TIMEOUT,
        RequestError::Incompatible => StatusCode::UNPROCESSABLE_ENTITY,
        RequestError::Upstream => StatusCode::BAD_GATEWAY,
    };
    response(status, None, Bytes::new())
}
