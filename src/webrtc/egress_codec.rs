use base64::{Engine as _, engine::general_purpose::STANDARD};
use sdp_types::Media;
use str0m::change::{SdpAnswer, SdpOffer};
use str0m::format::{Codec, CodecConfig, PayloadParams};
use str0m::media::Mid;

use crate::media::DynamicPayloadType;
use crate::signaling::H264Payload;

pub(super) const K2_HIGH_3_1: u32 = 0x64_001f;
pub(super) const ORCA_CONSTRAINED_HIGH_3_1: u32 = 0x64_0c1f;
use super::EgressError;

#[derive(Debug)]
pub(super) struct SelectedH264 {
    pub(super) mid: Mid,
    pub(super) payload_type: DynamicPayloadType,
    pub(super) codecs: CodecConfig,
    pub(super) constrained_high_compatibility: bool,
}

#[derive(Debug)]
struct H264ParameterSets {
    sps: Vec<u8>,
    pps: Vec<u8>,
}

pub(super) fn select_h264(
    offer: &SdpOffer,
    parsed_media: &[Media],
    upstream: &[H264Payload],
) -> Result<SelectedH264, EgressError> {
    let mut selected = None;
    for (media, parsed) in offer.media_lines.iter().zip(parsed_media) {
        if !media.direction().is_receiving() {
            continue;
        }
        for remote in media.rtp_params() {
            if remote.spec().codec != Codec::H264 || !matches_upstream(&remote, parsed, upstream)? {
                continue;
            }
            if selected.is_some() {
                return Err(EgressError::IncompatibleH264);
            }
            let payload_type = DynamicPayloadType::new(*remote.pt())?;
            let constrained_high_compatibility =
                is_constrained_high_compatibility(remote.spec().format.profile_level_id, upstream);
            let mut spec = remote.spec();
            if constrained_high_compatibility {
                spec.format.profile_level_id = Some(K2_HIGH_3_1);
            }
            let mut payload = PayloadParams::new(remote.pt(), None, spec);
            payload.set_fb_nack(false);
            payload.set_fb_pli(true);
            payload.set_fb_fir(true);
            selected = Some(SelectedH264 {
                mid: media.mid(),
                payload_type,
                codecs: CodecConfig::new_from_payload_params(vec![payload]),
                constrained_high_compatibility,
            });
        }
    }
    selected.ok_or(EgressError::IncompatibleH264)
}

fn matches_upstream(
    remote: &PayloadParams,
    media: &Media,
    upstream: &[H264Payload],
) -> Result<bool, EgressError> {
    let spec = remote.spec();
    let parameter_sets = offered_parameter_sets(media, *remote.pt())?;
    Ok(upstream.iter().any(|source| {
        spec.clock_rate.get() == source.clock_rate().value()
            && spec.format.packetization_mode.unwrap_or(0)
                == source.packetization_mode().unwrap_or(0)
            && h264_profiles_match(spec.format.profile_level_id, source.profile_level_id())
            && parameter_sets.as_ref().is_none_or(|parameter_sets| {
                source.parameter_sets().is_some_and(|source_sets| {
                    STANDARD.decode(source_sets.sps()).is_ok_and(|source_sps| {
                        source_sps.as_slice() == parameter_sets.sps.as_slice()
                    }) && STANDARD.decode(source_sets.pps()).is_ok_and(|source_pps| {
                        source_pps.as_slice() == parameter_sets.pps.as_slice()
                    })
                })
            })
    }))
}

fn h264_profiles_match(remote: Option<u32>, source: Option<u32>) -> bool {
    let remote = h264_profile(remote);
    let source = h264_profile(source);
    remote == source || (remote == ORCA_CONSTRAINED_HIGH_3_1 && source == K2_HIGH_3_1)
}

fn is_constrained_high_compatibility(remote: Option<u32>, upstream: &[H264Payload]) -> bool {
    h264_profile(remote) == ORCA_CONSTRAINED_HIGH_3_1
        && upstream
            .iter()
            .any(|source| h264_profile(source.profile_level_id()) == K2_HIGH_3_1)
}

fn h264_profile(profile_level_id: Option<u32>) -> u32 {
    const DEFAULT_PROFILE_LEVEL_ID: u32 = 0x42_e01f;
    profile_level_id.unwrap_or(DEFAULT_PROFILE_LEVEL_ID)
}

fn offered_parameter_sets(
    media: &Media,
    payload_type: u8,
) -> Result<Option<H264ParameterSets>, EgressError> {
    let payload = payload_type.to_string();
    let value = media.attributes.iter().find_map(|attribute| {
        if !attribute.attribute.eq_ignore_ascii_case("fmtp") {
            return None;
        }
        let value = attribute.value.as_deref()?;
        let (observed, parameters) = value.split_once(char::is_whitespace)?;
        (observed == payload).then_some(parameters)
    });
    let Some(value) = value else {
        return Ok(None);
    };
    let Some(encoded) = value.split(';').map(str::trim).find_map(|parameter| {
        let (key, value) = parameter.split_once('=')?;
        key.eq_ignore_ascii_case("sprop-parameter-sets")
            .then_some(value)
    }) else {
        return Ok(None);
    };
    let (sps, pps) = encoded
        .split_once(',')
        .filter(|(sps, pps)| !sps.is_empty() && !pps.is_empty() && !pps.contains(','))
        .ok_or(EgressError::MalformedOffer)?;
    let sps = STANDARD
        .decode(sps)
        .map_err(|_error| EgressError::MalformedOffer)?;
    let pps = STANDARD
        .decode(pps)
        .map_err(|_error| EgressError::MalformedOffer)?;
    Ok(Some(H264ParameterSets { sps, pps }))
}

pub(super) fn answer_selects_only(
    answer: &SdpAnswer,
    selected_mid: Mid,
    selected_payload_type: DynamicPayloadType,
) -> bool {
    let mut h264 = answer
        .media_lines
        .iter()
        .flat_map(|media| {
            let mid = media.mid();
            media
                .rtp_params()
                .into_iter()
                .map(move |payload| (mid, payload))
        })
        .filter(|(_, payload)| payload.spec().codec == Codec::H264);
    let selected = h264.next().is_some_and(|(mid, payload)| {
        let matches_mid = mid == selected_mid;
        let matches_payload_type = *payload.pt() == selected_payload_type.value();
        matches_mid && matches_payload_type
    });
    selected && h264.next().is_none()
}
