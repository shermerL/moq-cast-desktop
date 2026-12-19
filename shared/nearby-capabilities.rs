//! Optional, untrusted Nearby hints. The peer's broadcast and catalog remain authoritative.

use mdns_avcaps::{Capabilities, TXT_KEY};
use moq_tokio::mdns::{ApplicationTxt, TxtSnapshot};

pub(crate) fn registration(value: Option<&[u8; 16]>) -> ApplicationTxt {
    let mut txt = ApplicationTxt::default();
    txt.insert(TXT_KEY, value.map(<[u8; 16]>::as_slice))
        .expect("one fixed capability attribute fits an empty TXT extension");
    txt
}

pub(crate) fn read(txt: &TxtSnapshot) -> Option<Capabilities> {
    parse(txt.get(TXT_KEY))
}

fn parse(field: Option<Option<&[u8]>>) -> Option<Capabilities> {
    Capabilities::from_txt_value(field??).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use mdns_avcaps::{Media, VideoCodec};

    #[test]
    fn absent_bare_or_malformed_values_are_unknown_and_empty_is_valid() {
        assert_eq!(read(&TxtSnapshot::default()), None);
        for value in [
            None,
            Some(None),
            Some(Some(&b""[..])),
            Some(Some(b"invalid")),
            Some(Some(&[0xff; 16])),
        ] {
            assert_eq!(parse(value), None);
        }
        assert_eq!(
            parse(Some(Some(b"0000000000000000"))),
            Some(Capabilities::new())
        );
        let caps = Capabilities::new()
            .send([Media::Audio])
            .recv_video([VideoCodec::H265]);
        assert_eq!(parse(Some(Some(&caps.to_txt_value()))), Some(caps));
    }

    #[test]
    fn a_single_declaration_adds_twenty_two_bytes_to_the_service() {
        let value = Capabilities::new()
            .send_video([VideoCodec::H264])
            .to_txt_value();
        let mut txt = registration(Some(&value));
        assert_eq!(TXT_KEY.len() + value.len() + 2, 22);
        assert!(txt.insert("CAPS", None).is_err());
        assert!(registration(None).insert("CAPS", Some(&value)).is_err());
    }
}
