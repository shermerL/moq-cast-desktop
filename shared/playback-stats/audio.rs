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
                payload.observe(|| Some(consumer.stats().bytes));
                continue;
            }
        };
        match &result {
            Ok(Some(Read::End { .. })) => payload.observe_end(|| Some(consumer.stats().bytes)),
            Ok(Some(Read::Gap { .. })) => payload.observe_gap(),
            Ok(Some(_)) => payload.observe(|| Some(consumer.stats().bytes)),
            Ok(None) | Err(_) => payload.finish(|| Some(consumer.stats().bytes)),
        }
        return result;
    }
}
