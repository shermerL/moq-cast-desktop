//! Video format requested for one screen publication.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum VideoFormat {
    #[default]
    H264,
    H265,
    #[cfg(feature = "software-codecs")]
    Av1,
    #[cfg(feature = "software-codecs")]
    Vp8,
    #[cfg(feature = "software-codecs")]
    Vp9,
}

impl VideoFormat {
    pub(crate) const FORMATS: &'static [Self] = &[
        Self::H264,
        Self::H265,
        #[cfg(feature = "software-codecs")]
        Self::Av1,
        #[cfg(feature = "software-codecs")]
        Self::Vp8,
        #[cfg(feature = "software-codecs")]
        Self::Vp9,
    ];
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::H264 => "H.264",
            Self::H265 => "H.265",
            #[cfg(feature = "software-codecs")]
            Self::Av1 => "AV1",
            #[cfg(feature = "software-codecs")]
            Self::Vp8 => "VP8",
            #[cfg(feature = "software-codecs")]
            Self::Vp9 => "VP9",
        }
    }
}

/// The encoder bounds apply to the whole share, including on-demand reopens.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ResolutionLimit {
    #[cfg_attr(target_os = "macos", default)]
    Original,
    #[cfg_attr(not(target_os = "macos"), default)]
    P1080,
    P720,
}

impl ResolutionLimit {
    pub fn bounds(self) -> Option<(u32, u32)> {
        match self {
            Self::Original => None,
            Self::P1080 => Some((1920, 1080)),
            Self::P720 => Some((1280, 720)),
        }
    }

    pub fn label(self, chinese: bool) -> &'static str {
        match self {
            Self::Original if chinese => "原始尺寸",
            Self::Original => "Original",
            Self::P1080 => "1080p",
            Self::P720 => "720p",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ShareVideo {
    pub format: VideoFormat,
    pub limit: ResolutionLimit,
}

/// Recoverable encoder-open failures, reported by the publication owner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EncoderFailure {
    /// No candidate opened for the requested encoding configuration.
    Unavailable,
    /// A native encoder reported temporary resource contention.
    Busy,
    /// The original-size share failed before the first video rendition was ready.
    #[cfg(target_os = "macos")]
    OriginalSize,
}

/// The publication generation distinguishes this attempt from an older draft.
pub type FailedEncoder = (u64, EncoderFailure);
