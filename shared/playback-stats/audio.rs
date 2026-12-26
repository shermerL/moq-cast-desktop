//! Called by the sole owner of the audio decoder on each platform.
use moq_audio::decode::{Consumer, Read};
use moqcast_playback_stats::PayloadCounter;

pub(super) async fn read(
    consumer: &mut Consumer,
    payload: &PayloadCounter,
) -> Result<Option<Read>, moq_audio::Error> {
    loop {
        // Prefer real media. Only query an idle decoder when the sampler needs
        // a fresh total. A pending SDK read keeps its work in the consumer.
        let result = tokio::select! {
            biased;
            result = consumer.read() => result,
            _ = payload.poll_requested() => {
                let stats = consumer.stats();
                payload.observe(|| Some(stats.bytes));
                payload.observe_audio_stats(stats.frames, stats.errors);
                continue;
            }
        };
        match &result {
            Ok(Some(Read::End { .. })) => {
                let stats = consumer.stats();
                payload.observe_end(|| Some(stats.bytes));
                payload.observe_audio_stats(stats.frames, stats.errors);
            }
            Ok(Some(Read::Gap { .. })) => payload.observe_gap(),
            Ok(Some(_)) => {
                let stats = consumer.stats();
                payload.observe(|| Some(stats.bytes));
                payload.observe_audio_stats(stats.frames, stats.errors);
            }
            Ok(None) | Err(_) => {
                let stats = consumer.stats();
                payload.observe_audio_stats(stats.frames, stats.errors);
                payload.finish(|| Some(stats.bytes));
            }
        }
        return result;
    }
}
