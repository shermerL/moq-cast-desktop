// Each access unit is an independent libx265 Main IDR, generated with FFmpeg
// color=c=black/white:s=160x96 and repeat-headers=1:info=0:bframes=0.
use std::time::Duration;

pub(crate) fn feed(
    mut broadcast: moq_net::broadcast::Producer,
) -> anyhow::Result<impl Future<Output = anyhow::Result<()>>> {
    let catalog = moq_mux::catalog::Producer::<()>::new(&mut broadcast, Default::default())?;
    let track = broadcast
        .create_track("reference.hev1", catalog.track_info(1))
        .ok_or(moq_net::Error::Duplicate)?;
    let mut importer =
        moq_mux::codec::h265::Import::new(track, catalog.reserve(), Default::default())?;
    let samples = [
        include_bytes!("black.hevc").as_slice(),
        include_bytes!("white.hevc").as_slice(),
    ];
    Ok(async move {
        let _broadcast = broadcast;
        let mut tick = tokio::time::interval(Duration::from_millis(100));
        for index in 0_u64.. {
            tick.tick().await;
            let frame = moq_mux::container::Frame::new(
                moq_net::Timestamp::from_micros(index * 100_000)?,
                samples[index as usize % samples.len()],
            )
            .with_keyframe(true);
            importer.decode([frame])?;
        }
        Ok(())
    })
}
