//! One complete, independently decodable page per snapshot group.
//! The payload is a fixed big-endian header and one or two RGB8 PNGs.
use crate::slide_watch::Page;
use anyhow::{Context, Result, ensure};
use std::{io::Cursor, sync::Arc};

pub(crate) const TRACK: &str = "moqcast.slides.v1";
const HEADER: usize = 52;
const MAX_PNG: usize = 12 * 1024 * 1024;

pub(crate) fn is_presentation(catalog: &hang::catalog::Catalog<()>) -> bool {
    catalog.video.renditions.is_empty()
        && catalog.audio.renditions.is_empty()
        && catalog.binary.tracks.get(TRACK).is_some_and(|config| {
            config.mode == hang::catalog::Mode::Snapshot
                && config.broadcast.is_none()
                && config.track.as_deref().is_none_or(|name| name == TRACK)
        })
}

pub(crate) struct Reader {
    sub: moq_net::track::Subscriber,
    previous: Option<([u8; 16], u64, u32)>,
}

impl Reader {
    pub(crate) async fn open(broadcast: &moq_net::broadcast::Consumer) -> Result<Self> {
        let sub = broadcast.track(TRACK)?.subscribe(None).await?;
        Ok(Self {
            sub,
            previous: None,
        })
    }

    pub(crate) async fn next(&mut self) -> Result<Option<Arc<Page>>> {
        // Waiting on an unchanged slide is unlimited. Only an incomplete group
        // has a deadline. Read the latest group again after each decode.
        let Some(mut group) = self.sub.newest_group().await? else {
            return Ok(None);
        };
        let payload = tokio::time::timeout(std::time::Duration::from_secs(30), async {
            let frame = group.read_frame().await?.context("Empty slide group")?;
            ensure!(
                frame.payload.len() <= HEADER + MAX_PNG * 2,
                "Oversized slide"
            );
            ensure!(
                group.read_frame().await?.is_none(),
                "Unexpected second slide frame"
            );
            Ok::<_, anyhow::Error>(frame.payload)
        })
        .await??;
        let previous = self.previous;
        let page = tokio::task::spawn_blocking(move || decode(&payload, previous)).await??;
        self.previous = Some((page.session, page.revision, page.count));
        Ok(Some(Arc::new(page)))
    }
}

fn validate(
    session: [u8; 16],
    revision: u64,
    number: u32,
    count: u32,
    [w, h]: [usize; 2],
) -> Result<()> {
    ensure!(
        session != [0; 16] && revision > 0 && (1..=count).contains(&number),
        "Invalid slide identity"
    );
    ensure!(
        (1..=2560).contains(&w) && (1..=1440).contains(&h),
        "Invalid slide dimensions"
    );
    Ok(())
}

fn decode(buf: &[u8], previous: Option<([u8; 16], u64, u32)>) -> Result<Page> {
    ensure!(
        buf.len() >= HEADER && buf.starts_with(b"MCS1"),
        "Invalid slide header"
    );
    let session = buf[4..20].try_into()?;
    let revision = u64::from_be_bytes(buf[20..28].try_into()?);
    let field = |i: usize| u32::from_be_bytes(buf[i..i + 4].try_into().unwrap());
    let (number, count) = (field(28), field(32));
    let size = [field(36) as usize, field(40) as usize];
    validate(session, revision, number, count, size)?;
    if let Some((id, last, total)) = previous {
        ensure!(
            session == id && count == total && revision > last,
            "Unexpected slide revision"
        );
    }
    let (plain, marked) = (field(44) as usize, field(48) as usize);
    ensure!(
        (1..=MAX_PNG).contains(&plain) && marked <= MAX_PNG && buf.len() == HEADER + plain + marked,
        "Invalid slide lengths"
    );
    let (a, b) = buf[HEADER..].split_at(plain);
    let original = decode_png(a, size)?;
    // Never carry an older overlay forward, even when the new overlay is corrupt.
    let annotated = if b.is_empty() {
        None
    } else {
        decode_png(b, size).ok()
    };
    Ok(Page {
        session,
        revision,
        number,
        count,
        size,
        original,
        annotated,
    })
}

fn decode_png(bytes: &[u8], size: [usize; 2]) -> Result<Vec<u8>> {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_ignore_text_chunk(true);
    decoder.set_ignore_iccp_chunk(true);
    decoder.set_limits(png::Limits {
        bytes: 16 * 1024 * 1024,
    });
    let info = decoder.read_header_info()?;
    ensure!(
        [info.width as usize, info.height as usize] == size
            && info.color_type == png::ColorType::Rgb
            && info.bit_depth == png::BitDepth::Eight
            && !info.interlaced,
        "Unexpected slide PNG"
    );
    let mut reader = decoder.read_info()?;
    ensure!(
        reader.info().animation_control.is_none() && reader.info().trns.is_none(),
        "Slide PNG must be opaque and static"
    );
    let mut pixels = vec![0; size[0] * size[1] * 3];
    reader.next_frame(&mut pixels)?;
    reader.finish()?;
    Ok(pixels)
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn encode(page: &Page) -> Result<Vec<u8>> {
    validate(
        page.session,
        page.revision,
        page.number,
        page.count,
        page.size,
    )?;
    let [w, h] = page.size;
    let mut packet = Vec::new();
    packet.extend(b"MCS1");
    packet.extend(page.session);
    packet.extend(page.revision.to_be_bytes());
    for value in [page.number, page.count, w as u32, h as u32, 0, 0] {
        packet.extend(value.to_be_bytes());
    }
    for (offset, image) in [(44, Some(&page.original)), (48, page.annotated.as_ref())] {
        let Some(rgb) = image else { continue };
        ensure!(rgb.len() == w * h * 3, "Invalid RGB page");
        let start = packet.len();
        let mut encoder = png::Encoder::new(&mut packet, w as u32, h as u32);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        let mut writer = encoder.write_header()?;
        writer.write_image_data(rgb)?;
        writer.finish()?;
        let length = packet.len() - start;
        ensure!(length <= MAX_PNG, "Slide PNG too large");
        packet[offset..offset + 4].copy_from_slice(&(length as u32).to_be_bytes());
    }
    Ok(packet)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_size_identity_and_revision_are_rejected_before_display() {
        let page = Page::fixture();
        let packet = encode(&page).unwrap();
        assert_eq!(decode(&packet, None).unwrap(), *page);
        for end in [0, HEADER - 1, HEADER, packet.len() - 1] {
            assert!(decode(&packet[..end], None).is_err());
        }
        for offset in [28, 32, 36, 40, 44, 48] {
            let mut bad = packet.clone();
            bad[offset..offset + 4].fill(0);
            assert!(decode(&bad, None).is_err());
        }
        for prev in [(page.session, 1, 3), ([2; 16], 0, 3), (page.session, 0, 4)] {
            assert!(decode(&packet, Some(prev)).is_err());
        }
        let mut bad = packet;
        let end = bad.len();
        bad[end - 10] ^= 1;
        let fallback = decode(&bad, None).unwrap();
        assert_eq!(fallback.original, page.original);
        assert!(fallback.annotated.is_none());
        bad[HEADER] ^= 1;
        assert!(decode(&bad, None).is_err());
    }
}
