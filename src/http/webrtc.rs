use std::future::Future;
use std::net::IpAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt as _, Full, Limited};
use hyper::body::Incoming;
use hyper::header::{CONTENT_LENGTH, CONTENT_TYPE};
use hyper::{Request, Response, StatusCode};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::limits::{
    Bytes as ByteCount, DECODED_SDP_LIMIT, DOWNSTREAM_ANSWER_TIMEOUT, HTTP_BODY_LIMIT,
    HTTP_READ_TIMEOUT,
};
use crate::metrics::{GatewayState, Metrics};

use super::reservation::{NegotiationReservation, ViewerReservation};
use super::server::response;
use super::webrtc_error::{RequestError, error_response, map_answer_error};

/// Borrowing future returned by a downstream SDP answer provider.
pub type AnswerFuture<'a> =
    Pin<Box<dyn Future<Output = Result<AnswerSdp, AnswerError>> + Send + 'a>>;

#[derive(Debug, Clone, PartialEq, Eq)]
/// Validated nonempty downstream SDP offer and the HTTP-local ICE address.
pub struct OfferSdp {
    sdp: String,
    candidate_ip: IpAddr,
}

impl OfferSdp {
    fn parse(sdp: String, candidate_ip: IpAddr) -> Result<Self, RequestError> {
        if sdp.is_empty() {
            return Err(RequestError::Malformed);
        }
        if sdp.len() > byte_limit(DECODED_SDP_LIMIT)? {
            return Err(RequestError::Oversized);
        }
        if sdp
            .lines()
            .any(|line| !line.is_empty() && line.as_bytes().get(1) != Some(&b'='))
        {
            return Err(RequestError::Malformed);
        }
        sdp_types::Session::parse(sdp.as_bytes()).map_err(|_error| RequestError::Malformed)?;
        Ok(Self { sdp, candidate_ip })
    }

    #[must_use]
    /// Returns the validated SDP text.
    pub fn as_str(&self) -> &str {
        &self.sdp
    }

    pub(super) const fn candidate_ip(&self) -> IpAddr {
        self.candidate_ip
    }

    pub(super) fn requires_tcp_passive(&self) -> bool {
        !self.sdp.lines().any(|line| {
            line.strip_prefix("a=candidate:")
                .and_then(|candidate| candidate.split_ascii_whitespace().nth(2))
                .is_some_and(|protocol| protocol.eq_ignore_ascii_case("udp"))
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
/// Validated nonempty downstream SDP answer within the decoded SDP limit.
pub struct AnswerSdp(String);

impl AnswerSdp {
    /// Validates answer SDP produced by the peer layer.
    pub fn new(sdp: String) -> Result<Self, AnswerError> {
        let limit = byte_limit(DECODED_SDP_LIMIT).map_err(|_| AnswerError::UpstreamProtocol)?;
        if sdp.is_empty() || sdp.len() > limit {
            return Err(AnswerError::UpstreamProtocol);
        }
        Ok(Self(sdp))
    }

    fn into_inner(self) -> String {
        self.0
    }
}

/// Produces a downstream answer after the HTTP boundary owns the viewer slot.
pub trait WebRtcAnswerer: Send + Sync + std::fmt::Debug {
    /// Negotiates one validated offer.
    fn answer<'a>(&'a self, offer: &'a OfferSdp) -> AnswerFuture<'a>;

    /// Reports whether the answerer owns viewer and negotiation reservations.
    fn owns_request_lifecycle(&self) -> bool {
        false
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[non_exhaustive]
/// Typed peer-layer failures mapped by the HTTP boundary.
pub enum AnswerError {
    /// A downstream consumer is already active or being negotiated.
    #[error("downstream viewer is already reserved")]
    ViewerConflict,
    /// No approved H.264 profile and packetization intersection exists.
    #[error("no compatible H.264 intersection")]
    IncompatibleH264,
    /// Upstream signaling or peer negotiation violated its protocol contract.
    #[error("upstream protocol failed")]
    UpstreamProtocol,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct JsonOffer {
    #[serde(rename = "type")]
    kind: String,
    sdp: String,
}

#[derive(Debug, Serialize)]
struct JsonAnswer<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    sdp: &'a str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WireForm {
    Sdp,
    Json,
}

pub(super) async fn handle(
    request: Request<Incoming>,
    answerer: &Arc<dyn WebRtcAnswerer>,
    metrics: &Arc<Metrics>,
    candidate_ip: IpAddr,
) -> Response<Full<Bytes>> {
    match exchange(request, answerer, metrics, candidate_ip).await {
        Ok(response) => response,
        Err(error) => error_response(error),
    }
}

async fn exchange(
    request: Request<Incoming>,
    answerer: &Arc<dyn WebRtcAnswerer>,
    metrics: &Arc<Metrics>,
    candidate_ip: IpAddr,
) -> Result<Response<Full<Bytes>>, RequestError> {
    let form = parse_content_type(&request)?;
    enforce_declared_size(&request)?;
    let body = collect_body(request.into_body()).await?;
    let offer = parse_offer(form, &body, candidate_ip)?;
    let owned_lifecycle = answerer.owns_request_lifecycle();
    let reservation = if owned_lifecycle {
        None
    } else {
        Some(ViewerReservation::acquire(Arc::clone(metrics)).map_err(|()| RequestError::Conflict)?)
    };
    let _negotiation = if owned_lifecycle {
        None
    } else {
        Some(
            NegotiationReservation::acquire(Arc::clone(metrics))
                .map_err(|()| RequestError::Conflict)?,
        )
    };
    if reservation.is_some() {
        metrics.set_state(GatewayState::NegotiatingEgress);
    }
    let answer = tokio::time::timeout(duration(DOWNSTREAM_ANSWER_TIMEOUT), answerer.answer(&offer))
        .await
        .map_err(|_elapsed| RequestError::Timeout)?
        .map_err(map_answer_error)?;
    let response = encode_answer(form, answer)?;
    drop(reservation);
    Ok(response)
}

fn parse_content_type(request: &Request<Incoming>) -> Result<WireForm, RequestError> {
    let value = request
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .ok_or(RequestError::UnsupportedContent)?;
    let essence = value
        .split_once(';')
        .map_or(value, |(essence, _parameters)| essence)
        .trim();
    if essence.eq_ignore_ascii_case("application/sdp") {
        Ok(WireForm::Sdp)
    } else if essence.eq_ignore_ascii_case("application/json") {
        Ok(WireForm::Json)
    } else {
        Err(RequestError::UnsupportedContent)
    }
}

fn enforce_declared_size(request: &Request<Incoming>) -> Result<(), RequestError> {
    let Some(value) = request.headers().get(CONTENT_LENGTH) else {
        return Ok(());
    };
    let length = value
        .to_str()
        .ok()
        .and_then(|raw| raw.parse::<u64>().ok())
        .ok_or(RequestError::Malformed)?;
    if length > HTTP_BODY_LIMIT.get() {
        return Err(RequestError::Oversized);
    }
    Ok(())
}

async fn collect_body(body: Incoming) -> Result<Bytes, RequestError> {
    let collected = tokio::time::timeout(
        duration(HTTP_READ_TIMEOUT),
        Limited::new(body, byte_limit(HTTP_BODY_LIMIT)?).collect(),
    )
    .await
    .map_err(|_elapsed| RequestError::Timeout)?
    .map_err(|error| {
        if error
            .downcast_ref::<http_body_util::LengthLimitError>()
            .is_some()
        {
            RequestError::Oversized
        } else {
            RequestError::Malformed
        }
    })?;
    Ok(collected.to_bytes())
}

fn parse_offer(
    form: WireForm,
    body: &[u8],
    candidate_ip: IpAddr,
) -> Result<OfferSdp, RequestError> {
    match form {
        WireForm::Sdp => OfferSdp::parse(
            std::str::from_utf8(body)
                .map_err(|_error| RequestError::Malformed)?
                .to_owned(),
            candidate_ip,
        ),
        WireForm::Json => {
            let offer: JsonOffer =
                serde_json::from_slice(body).map_err(|_error| RequestError::Malformed)?;
            if offer.kind != "offer" {
                return Err(RequestError::Malformed);
            }
            OfferSdp::parse(offer.sdp, candidate_ip)
        }
    }
}

fn encode_answer(form: WireForm, answer: AnswerSdp) -> Result<Response<Full<Bytes>>, RequestError> {
    let answer = answer.into_inner();
    match form {
        WireForm::Sdp => Ok(response(
            StatusCode::CREATED,
            Some((CONTENT_TYPE, "application/sdp")),
            Bytes::from(answer),
        )),
        WireForm::Json => {
            let body = serde_json::to_vec(&JsonAnswer {
                kind: "answer",
                sdp: &answer,
            })
            .map_err(|_error| RequestError::Upstream)?;
            Ok(response(
                StatusCode::OK,
                Some((CONTENT_TYPE, "application/json")),
                Bytes::from(body),
            ))
        }
    }
}

const fn duration(value: crate::limits::DurationMillis) -> Duration {
    Duration::from_millis(value.get())
}

fn byte_limit(value: ByteCount) -> Result<usize, RequestError> {
    usize::try_from(value.get()).map_err(|_error| RequestError::Oversized)
}
