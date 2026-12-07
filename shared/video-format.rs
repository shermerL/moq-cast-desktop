//! Video format requested for one screen publication.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum VideoFormat {
    #[default]
    H264,
    H265,
    #[cfg(feature = "software-codecs")]
    Av1,
}

impl VideoFormat {
    pub(crate) const FORMATS: &'static [Self] = &[
        Self::H264,
        Self::H265,
        #[cfg(feature = "software-codecs")]
        Self::Av1,
    ];
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::H264 => "H.264",
            Self::H265 => "H.265",
            #[cfg(feature = "software-codecs")]
            Self::Av1 => "AV1",
        }
    }
}
