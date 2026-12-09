//! Packet boundaries from the independently decoded 1080p30 reference vectors.
use crate::video_format::VideoFormat;

pub(super) fn vector(
    format: VideoFormat,
) -> (&'static [u8], &'static [(usize, usize)], &'static str) {
    match format {
        VideoFormat::H264 => (
            include_bytes!("vectors/motion.h264"),
            &[
                (0, 1134),
                (1134, 165),
                (1299, 183),
                (1482, 183),
                (1665, 183),
                (1848, 183),
                (2031, 169),
                (2200, 170),
            ],
            "avc3.640028",
        ),
        VideoFormat::H265 => (
            include_bytes!("vectors/motion.hevc"),
            &[
                (0, 681),
                (681, 145),
                (826, 138),
                (964, 149),
                (1113, 144),
                (1257, 145),
                (1402, 141),
                (1543, 147),
            ],
            "hev1.1.6.L120.B0",
        ),
        #[cfg(feature = "software-codecs")]
        VideoFormat::Av1 => (
            include_bytes!("vectors/motion-av1.ivf"),
            &[
                (44, 159),
                (215, 287),
                (514, 329),
                (855, 235),
                (1102, 202),
                (1316, 285),
                (1613, 364),
                (1989, 268),
            ],
            "av01.0.08M.08.0.110.02.02.01.0",
        ),
        #[cfg(feature = "software-codecs")]
        VideoFormat::Vp8 => (
            include_bytes!("vectors/motion-vp8.ivf"),
            &[
                (44, 3600),
                (3656, 128),
                (3796, 119),
                (3927, 119),
                (4058, 119),
                (4189, 119),
                (4320, 119),
                (4451, 119),
            ],
            "vp8",
        ),
        #[cfg(feature = "software-codecs")]
        VideoFormat::Vp9 => (
            include_bytes!("vectors/motion-vp9.ivf"),
            &[
                (44, 312),
                (368, 182),
                (562, 64),
                (638, 93),
                (743, 119),
                (874, 113),
                (999, 119),
                (1130, 115),
            ],
            "vp09.00.40.08",
        ),
    }
}
