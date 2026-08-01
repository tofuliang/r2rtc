use thiserror::Error;

const NAL_TYPE_MASK: u8 = 0x1f;
const STAP_A: u8 = 24;
const FU_A: u8 = 28;
const IDR: u8 = 5;
const SPS: u8 = 7;
const PPS: u8 = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum H264Fragment {
    Independent { idr: bool, recovery_prefix: bool },
    FuStart { idr: bool },
    FuMiddle,
    FuEnd,
}

impl H264Fragment {
    pub(super) const fn starts_idr(self) -> bool {
        matches!(
            self,
            Self::Independent { idr: true, .. } | Self::FuStart { idr: true }
        )
    }

    pub(super) const fn can_prefix_idr(self) -> bool {
        matches!(
            self,
            Self::Independent {
                recovery_prefix: true,
                ..
            }
        )
    }
}

#[derive(Debug, Clone, Copy, Error, PartialEq, Eq)]
pub(super) enum H264MetadataError {
    #[error("H.264 RTP payload is empty")]
    Empty,
    #[error("H.264 RTP packetization metadata is malformed")]
    Malformed,
    #[error("H.264 RTP packetization mode is unsupported")]
    Unsupported,
}

pub(super) fn classify(payload: &[u8]) -> Result<H264Fragment, H264MetadataError> {
    let indicator = *payload.first().ok_or(H264MetadataError::Empty)?;
    match indicator & NAL_TYPE_MASK {
        nal_type @ 1..=23 => Ok(H264Fragment::Independent {
            idr: nal_type == IDR,
            recovery_prefix: matches!(nal_type, SPS | PPS),
        }),
        STAP_A => classify_stap_a(payload),
        FU_A => classify_fu_a(payload),
        _ => Err(H264MetadataError::Unsupported),
    }
}

fn classify_stap_a(payload: &[u8]) -> Result<H264Fragment, H264MetadataError> {
    let mut remaining = payload.get(1..).ok_or(H264MetadataError::Malformed)?;
    let mut idr = false;
    let mut recovery_prefix = true;
    let mut nal_count = 0_u64;
    while !remaining.is_empty() {
        let [high, low] = remaining.get(..2).ok_or(H264MetadataError::Malformed)? else {
            return Err(H264MetadataError::Malformed);
        };
        let length = usize::from(u16::from_be_bytes([*high, *low]));
        if length == 0 {
            return Err(H264MetadataError::Malformed);
        }
        let nal = remaining
            .get(2..2 + length)
            .ok_or(H264MetadataError::Malformed)?;
        let header = *nal.first().ok_or(H264MetadataError::Malformed)?;
        let nal_type = header & NAL_TYPE_MASK;
        idr |= nal_type == IDR;
        recovery_prefix &= matches!(nal_type, SPS | PPS);
        nal_count = nal_count.saturating_add(1);
        remaining = remaining
            .get(2 + length..)
            .ok_or(H264MetadataError::Malformed)?;
    }
    if nal_count == 0 {
        return Err(H264MetadataError::Malformed);
    }
    Ok(H264Fragment::Independent {
        idr,
        recovery_prefix,
    })
}

fn classify_fu_a(payload: &[u8]) -> Result<H264Fragment, H264MetadataError> {
    let header = *payload.get(1).ok_or(H264MetadataError::Malformed)?;
    if payload.len() == 2 || header & 0x20 != 0 || header & NAL_TYPE_MASK == 0 {
        return Err(H264MetadataError::Malformed);
    }
    let start = header & 0x80 != 0;
    let end = header & 0x40 != 0;
    match (start, end) {
        (true, false) => Ok(H264Fragment::FuStart {
            idr: header & NAL_TYPE_MASK == IDR,
        }),
        (false, true) => Ok(H264Fragment::FuEnd),
        (false, false) => Ok(H264Fragment::FuMiddle),
        (true, true) => Err(H264MetadataError::Malformed),
    }
}
