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

/// Recoverable encoder-open failures, reported by the publication owner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EncoderFailure {
    /// No candidate opened for the requested encoding configuration.
    Unavailable,
    /// A native encoder reported temporary resource contention.
    Busy,
}

/// The publication generation distinguishes this attempt from an older draft.
pub type FailedEncoder = (u64, EncoderFailure);
