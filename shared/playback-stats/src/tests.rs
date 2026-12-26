use super::*;

fn secs(ms: u64) -> Duration {
    Duration::from_millis(ms)
}

fn with_decoder() -> (History, DecoderCounter) {
    let counts = Arc::<Counts>::default();
    let mut h = History {
        decoder: Some(Decoder {
            generation: 1,
            counts: counts.clone(),
            last_sequence: None,
            accepted: 0,
        }),
        ..History::default()
    };
    h.set_enabled(Duration::ZERO, true);
    let source = h.video.attach(Duration::ZERO);
    (
        h,
        DecoderCounter {
            counts,
            source,
            session: Weak::new(),
        },
    )
}

fn attach_audio(h: &mut History, enabled: bool) -> PayloadCounter {
    h.audio.attach(enabled, SessionClock::new(), Weak::new())
}

fn live_source(initial: u64) -> (Arc<AtomicU64>, impl Fn() -> u64 + Send + Sync + 'static) {
    let total = Arc::new(AtomicU64::new(initial));
    let reader = total.clone();
    (total, move || reader.load(Relaxed))
}

#[test]
fn interval_uses_actual_elapsed_and_independent_delivery() {
    let (mut h, reader) = with_decoder();
    for _ in 0..33 {
        reader.decoded();
    }
    h.tick(secs(995), false);
    assert!(h.samples.is_empty());
    h.tick(secs(1100), false);
    let point = h.samples[0];
    assert!((point.decoded_fps.unwrap() - 30.0).abs() < 1e-10);
    assert_eq!(point.ui_fps, Some(0.0));
    h.decoder.as_mut().unwrap().accepted = 9;
    h.tick(secs(2000), false);
    assert_eq!(h.samples[1].decoded_fps, Some(0.0));
    assert_eq!(h.samples[1].ui_fps, Some(10.0));
    assert_eq!(h.missed, 0);
}

#[test]
fn missed_deadlines_leave_one_gap_without_catch_up() {
    let (mut h, _) = with_decoder();
    h.tick(secs(1000), false);
    h.tick(secs(86_400_200), false);
    assert_eq!(h.samples.len(), 1);
    let gap = h.samples[0];
    assert_eq!((gap.decoded_fps, gap.ui_fps), (None, None));
    assert!((gap.at - gap.start - 60.0).abs() < 1e-9);
    assert_eq!(h.missed, 86_398);
    h.tick(secs(86_401_000), false);
    assert_eq!(h.samples.back().unwrap().ui_fps, Some(0.0));
}

#[test]
fn age_and_capacity_bound_history_and_marker_spam() {
    let (mut h, _) = with_decoder();
    for second in 1..=200 {
        h.tick(Duration::from_secs(second), false);
    }
    assert_eq!(h.samples.len(), 60);
    assert_eq!(h.samples[0].start, 140.0);
    for _ in 0..500 {
        h.mark(Duration::from_secs(200), MarkKind::User);
    }
    assert_eq!(h.marks.len(), EVENTS);
    assert_eq!(h.overwritten_marks, 436);
    h.prune(Duration::from_secs(261));
    assert!(h.marks.is_empty() && h.samples.is_empty());
}

#[test]
fn inactive_stale_and_duplicate_callbacks_cannot_pollute_new_measurements() {
    let owner = PlaybackStats::default();
    let old = owner.begin(3);
    let old_reader = old.decoder(1);
    old_reader.decoded();
    assert!(!owner.is_sampling(3));
    assert_eq!(old_reader.counts.decoded.load(Relaxed), 0);
    assert!(!old.session.state.lock().unwrap().worker);
    owner.set_sampling(3, true);
    owner.mark(3);
    let watcher = owner.begin(4);
    let fresh = owner.snapshot(4).unwrap();
    assert!(!fresh.enabled && fresh.marks.is_empty() && fresh.samples.is_empty());
    assert!(!old_reader.counts.enabled.load(Relaxed));
    let first = watcher.decoder(5);
    owner.accepted(4, 5, 1);
    owner.set_sampling(4, true);
    owner.accepted(4, 5, 1);
    owner.accepted(4, 5, 3);
    owner.accepted(4, 5, 2);
    owner.accepted(3, 5, 4);
    assert_eq!(
        watcher
            .session
            .state
            .lock()
            .unwrap()
            .decoder
            .as_ref()
            .unwrap()
            .accepted,
        1
    );
    watcher.clear_decoder();
    let second = watcher.decoder(6);
    first.decoded();
    old_reader.decoded();
    second.decoded();
    owner.accepted(4, 5, 9);
    owner.mark(3);
    owner.mark(4);
    drop(old);
    let h = watcher.session.state.lock().unwrap();
    let d = h.decoder.as_ref().unwrap();
    assert_eq!((d.counts.decoded.load(Relaxed), d.accepted), (1, 0));
    assert_eq!(
        h.marks.iter().filter(|m| m.kind == MarkKind::User).count(),
        1
    );
    assert!(h.baseline.is_none());
    drop(h);
    drop(watcher);
    assert!(owner.snapshot(4).is_none());
    assert!(!second.counts.enabled.load(Relaxed));
}

#[test]
fn unobserved_decoder_and_counter_reset_are_unavailable() {
    let mut h = History::default();
    h.set_enabled(Duration::ZERO, true);
    h.tick(PERIOD, false);
    assert_eq!(h.samples[0].ui_fps, None);
    let (mut h, _) = with_decoder();
    h.baseline = Some((99, 4));
    h.tick(PERIOD, false);
    assert_eq!(h.samples[0].decoded_fps, None);
    assert_eq!(h.samples[0].ui_fps, None);
    h.tick(PERIOD * 2, false);
    assert_eq!(h.samples[1].decoded_fps, Some(0.0));
}

#[test]
fn verified_interrupt_breaks_an_otherwise_on_time_interval() {
    let (mut h, _) = with_decoder();
    h.tick(PERIOD, true);
    assert_eq!(h.samples[0].decoded_fps, None);
    assert_eq!(h.missed, 0); // the deadline was observed, but the interval is incomplete
    h.tick(PERIOD * 2, false);
    assert_eq!(h.samples[1].ui_fps, Some(0.0));
}

#[test]
fn stopping_sampling_freezes_marks_and_window_until_explicit_restart() {
    let owner = PlaybackStats::default();
    let session = owner.begin(7);
    session.decoder(1);
    let mut h = session.session.state.lock().unwrap();
    h.set_enabled(Duration::ZERO, true);
    h.tick(PERIOD, false);
    h.mark(PERIOD, MarkKind::User);
    h.set_enabled(PERIOD * 2, false);
    drop(h);
    let snap = owner.snapshot(7).unwrap();
    assert_eq!(snap.now, 2.0);
    assert_eq!(snap.samples.len(), 1);
    assert_eq!(snap.marks.len(), 1);
    let mut h = session.session.state.lock().unwrap();
    h.set_enabled(PERIOD * 100, true);
    assert!(h.marks.is_empty() && h.samples.is_empty() && h.frozen_at.is_none());
}

#[test]
fn payload_uses_exact_1s_1250ms_and_short_windows() {
    let (mut h, video) = with_decoder();
    let (video_bytes, read_video) = live_source(100);
    video.set_payload_source(read_video);
    let audio = attach_audio(&mut h, true);

    // First tick establishes baselines because both sources were attached after enable.
    audio.observe(|| Some(40));
    h.tick(secs(1000), false);
    assert_eq!(
        (h.samples[0].video_mbps, h.samples[0].audio_mbps),
        (None, None)
    );

    // Exact 1.00s interval: 250_000 B => 2.0 Mbps, 12_000 B => 0.096 Mbps.
    video_bytes.store(250_100, Relaxed);
    audio.observe(|| Some(12_040));
    h.tick(secs(2000), false);
    assert!((h.samples[1].video_mbps.unwrap() - 2.0).abs() < 1e-10);
    assert!((h.samples[1].audio_mbps.unwrap() - 0.096).abs() < 1e-10);

    // 1.25s late tick (no skipped deadline): 625_000 B => 4.0 Mbps, 15_000 B => 0.096 Mbps.
    video_bytes.store(875_100, Relaxed);
    audio.observe(|| Some(27_040));
    h.tick(secs(3250), false);
    assert!((h.samples[2].video_mbps.unwrap() - 4.0).abs() < 1e-10);
    assert!((h.samples[2].audio_mbps.unwrap() - 0.096).abs() < 1e-10);
    assert_eq!(h.missed, 0);

    // Following short 0.75s window back onto the 4.0s deadline: 187_500 B => 2.0 Mbps, 9_000 B => 0.096 Mbps.
    video_bytes.store(1_062_600, Relaxed);
    audio.observe(|| Some(36_040));
    h.tick(secs(4000), false);
    assert!((h.samples[3].video_mbps.unwrap() - 2.0).abs() < 1e-10);
    assert!((h.samples[3].audio_mbps.unwrap() - 0.096).abs() < 1e-10);
}

#[test]
fn video_true_zero_and_audio_missing_rebaseline_prevent_fake_zero_and_recovery_spike() {
    let (mut h, video) = with_decoder();
    let (video_bytes, read_video) = live_source(100);
    video.set_payload_source(read_video);
    let audio = attach_audio(&mut h, true);

    audio.observe(|| Some(1_000));
    h.tick(PERIOD, false);
    assert_eq!(
        (h.samples[0].video_mbps, h.samples[0].audio_mbps),
        (None, None)
    );

    // Static video (no frames while reader waits) reports true zero across multiple ticks,
    // while audio repeating the exact same completed total also reports true zero.
    audio.observe(|| Some(1_000));
    h.tick(PERIOD * 2, false);
    assert_eq!(
        (h.samples[1].video_mbps, h.samples[1].audio_mbps),
        (Some(0.0), Some(0.0))
    );
    assert_eq!(h.samples[1].decoded_fps, Some(0.0));

    // Video stays static (still true zero); audio has no completed read -> None (not fake zero).
    h.tick(PERIOD * 3, false);
    assert_eq!(
        (h.samples[2].video_mbps, h.samples[2].audio_mbps),
        (Some(0.0), None)
    );

    // Video resumes immediately without losing a second (even before decoded/UI frames arrive);
    // audio completes a burst covering 2s and must re-baseline (None) rather than spiking
    // with a mismatched 1s denominator.
    video_bytes.store(125_100, Relaxed);
    audio.observe(|| Some(25_000));
    h.tick(PERIOD * 4, false);
    assert!((h.samples[3].video_mbps.unwrap() - 1.0).abs() < 1e-10);
    assert_eq!(h.samples[3].decoded_fps, Some(0.0));
    assert_eq!(h.samples[3].ui_fps, Some(0.0));
    assert_eq!(h.samples[3].audio_mbps, None);

    // Next normal audio read measures cleanly from the fresh baseline.
    video_bytes.store(250_100, Relaxed);
    audio.observe(|| Some(37_000));
    h.tick(PERIOD * 5, false);
    assert!((h.samples[4].video_mbps.unwrap() - 1.0).abs() < 1e-10);
    assert!((h.samples[4].audio_mbps.unwrap() - 0.096).abs() < 1e-10);

    // Explicit None audio observation also leaves a gap and re-baselines cleanly.
    audio.observe(|| None);
    h.tick(PERIOD * 6, false);
    assert_eq!(h.samples[5].audio_mbps, None);
    audio.observe(|| Some(50_000));
    h.tick(PERIOD * 7, false);
    assert_eq!(h.samples[6].audio_mbps, None);
    audio.observe(|| Some(62_000));
    h.tick(PERIOD * 8, false);
    assert!((h.samples[7].audio_mbps.unwrap() - 0.096).abs() < 1e-10);
}

#[test]
fn counter_decrease_and_non_positive_elapsed_reset_cleanly() {
    let (mut h, video) = with_decoder();
    let (video_bytes, read_video) = live_source(500_000);
    video.set_payload_source(read_video);
    let audio = attach_audio(&mut h, true);

    audio.observe(|| Some(90_000));
    h.tick(PERIOD, false);
    assert_eq!(
        (h.samples[0].video_mbps, h.samples[0].audio_mbps),
        (None, None)
    );

    // Both counters decrease -> unavailable on this tick, re-baselined to the lower totals.
    video_bytes.store(10, Relaxed);
    audio.observe(|| Some(50));
    h.tick(PERIOD * 2, false);
    assert_eq!(
        (h.samples[1].video_mbps, h.samples[1].audio_mbps),
        (None, None)
    );

    // Subsequent increase measures accurately from the reset totals.
    video_bytes.store(125_010, Relaxed);
    audio.observe(|| Some(12_050));
    h.tick(PERIOD * 3, false);
    assert!((h.samples[2].video_mbps.unwrap() - 1.0).abs() < 1e-10);
    assert!((h.samples[2].audio_mbps.unwrap() - 0.096).abs() < 1e-10);

    // Non-positive denominator never produces NaN or infinity.
    assert_eq!(rate_mbps(125_000, Some(0.0)), None);
    assert_eq!(rate_mbps(125_000, Some(-1.0)), None);
    assert_eq!(rate_mbps(125_000, Some(f64::NAN)), None);
    assert_eq!(rate_mbps(125_000, None), None);
}

#[test]
fn disable_reopen_and_suspend_leave_gaps_without_spikes() {
    let watch = PlaybackStats::default().begin(1);
    let video = watch.decoder(1);
    let audio = watch.audio();
    let video_bytes = Arc::new(AtomicU64::new(10_000));
    let video_reads = Arc::new(AtomicU64::new(0));
    {
        let bytes = video_bytes.clone();
        let reads = video_reads.clone();
        video.set_payload_source(move || {
            reads.fetch_add(1, Relaxed);
            bytes.load(Relaxed)
        });
    }

    // Sampling is off: neither live video nor audio observe runs.
    audio.observe(|| panic!("sampling is off before enable"));
    assert_eq!(video_reads.load(Relaxed), 0);

    // Enabling snapshots the already-attached live video source at t = 0.
    let mut h = watch.session.state.lock().unwrap();
    h.set_enabled(Duration::ZERO, true);
    assert_eq!(video_reads.load(Relaxed), 1);

    video_bytes.store(135_000, Relaxed);
    audio.observe(|| Some(1_000));
    h.tick(PERIOD, false);
    assert!((h.samples[0].video_mbps.unwrap() - 1.0).abs() < 1e-10);
    assert_eq!(h.samples[0].audio_mbps, None);

    video_bytes.store(260_000, Relaxed);
    audio.observe(|| Some(13_000));
    h.tick(PERIOD * 2, false);
    assert!((h.samples[1].video_mbps.unwrap() - 1.0).abs() < 1e-10);
    assert!((h.samples[1].audio_mbps.unwrap() - 0.096).abs() < 1e-10);

    // Suspend / interrupted tick: emits gap, re-baselines video at wake, discards pre-wake audio.
    video_bytes.store(5_000_000, Relaxed);
    audio.observe(|| Some(200_000));
    h.tick(PERIOD * 3, true);
    let suspended = h.samples.back().unwrap();
    assert_eq!((suspended.video_mbps, suspended.audio_mbps), (None, None));

    // After wake, video resumes cleanly without spike; stale pre-wake audio is ignored until a fresh read.
    video_bytes.store(5_125_000, Relaxed);
    h.tick(PERIOD * 4, false);
    let post_wake = h.samples.back().unwrap();
    assert!((post_wake.video_mbps.unwrap() - 1.0).abs() < 1e-10);
    assert_eq!(post_wake.audio_mbps, None);

    // Missed deadline (sleep without explicit interrupted flag): same clean gap + re-baseline.
    video_bytes.store(9_000_000, Relaxed);
    audio.observe(|| Some(400_000));
    h.tick(PERIOD * 6, false);
    let missed = h.samples.back().unwrap();
    assert_eq!((missed.video_mbps, missed.audio_mbps), (None, None));

    // Disable sampling: video source is not polled, audio closure is not called.
    let reads_before_disable = video_reads.load(Relaxed);
    h.set_enabled(PERIOD * 6, false);
    video_bytes.store(20_000_000, Relaxed);
    audio.observe(|| panic!("sampling is off after disable"));
    h.tick(PERIOD * 7, false);
    assert_eq!(video_reads.load(Relaxed), reads_before_disable);

    // Reopen sampling at t = 7s: video snapshots 20_000_000 at reopen (no spike from disabled period),
    // while stale audio from t = 6s is ignored and first post-reopen audio read only sets baseline.
    h.set_enabled(PERIOD * 7, true);
    video_bytes.store(20_125_000, Relaxed);
    audio.observe(|| Some(500_000));
    h.tick(PERIOD * 8, false);
    let reopened = h.samples.back().unwrap();
    assert!((reopened.video_mbps.unwrap() - 1.0).abs() < 1e-10);
    assert_eq!(reopened.audio_mbps, None);

    video_bytes.store(20_250_000, Relaxed);
    audio.observe(|| Some(512_000));
    h.tick(PERIOD * 9, false);
    let steady = h.samples.back().unwrap();
    assert!((steady.video_mbps.unwrap() - 1.0).abs() < 1e-10);
    assert!((steady.audio_mbps.unwrap() - 0.096).abs() < 1e-10);
}

#[test]
fn replacing_either_reader_preserves_the_other_tracks_clock() {
    let watch = PlaybackStats::default().begin(1);
    let video = watch.decoder(1);
    let (v1_bytes, v1_read) = live_source(0);
    video.set_payload_source(v1_read);
    let audio = watch.audio();
    watch
        .session
        .state
        .lock()
        .unwrap()
        .set_enabled(Duration::ZERO, true);
    let tick = |second| {
        let mut h = watch.session.state.lock().unwrap();
        h.tick(PERIOD * second, false);
        let s = h.samples.back().unwrap();
        (s.video_mbps, s.audio_mbps)
    };

    v1_bytes.store(125_000, Relaxed);
    audio.observe(|| Some(0));
    assert_eq!(tick(1), (Some(1.0), None));

    // Replacing audio only invalidates audio; old audio callback is disabled and ignored.
    let next_audio = watch.audio();
    audio.observe(|| panic!("replaced audio reader must not observe"));
    next_audio.observe(|| Some(500));
    v1_bytes.store(250_000, Relaxed);
    assert_eq!(tick(2), (Some(1.0), None));

    // Clearing video only invalidates video; audio keeps measuring continuously.
    watch.clear_decoder();
    v1_bytes.store(900_000, Relaxed);
    next_audio.observe(|| Some(8_500));
    assert_eq!(tick(3), (None, Some(0.064)));

    // Opening a new video decoder mid-stream re-baselines video on its first tick,
    // emits DecoderChanged mark, and preserves audio continuity.
    let next_video = watch.decoder(2);
    let (v2_bytes, v2_read) = live_source(1);
    next_video.set_payload_source(v2_read);
    next_audio.observe(|| Some(16_500));
    assert_eq!(tick(4), (None, Some(0.064)));

    // Dropping audio stops only audio; video produces exact rate from its baseline.
    next_audio.observe(|| Some(24_500));
    drop(next_audio);
    v2_bytes.store(375_001, Relaxed);
    assert_eq!(tick(5), (Some(3.0), None));

    // Re-setting a payload source on the same DecoderCounter safely re-baselines without mixing.
    let (v3_bytes, v3_read) = live_source(10_000_000);
    next_video.set_payload_source(v3_read);
    assert_eq!(tick(6), (None, None));
    v3_bytes.store(10_250_000, Relaxed);
    assert_eq!(tick(7), (Some(2.0), None));

    let h = watch.session.state.lock().unwrap();
    assert_eq!(
        h.marks
            .iter()
            .filter(|m| m.kind == MarkKind::DecoderChanged)
            .count(),
        1
    );
}

#[test]
fn dropped_and_invalidated_decoder_sources_are_never_read_again() {
    struct DropFlag(Arc<AtomicBool>);
    impl Drop for DropFlag {
        fn drop(&mut self) {
            self.0.store(true, Relaxed);
        }
    }

    let owner = PlaybackStats::default();
    let watch = owner.begin(1);
    watch
        .session
        .state
        .lock()
        .unwrap()
        .set_enabled(Duration::ZERO, true);

    // Case 1: Dropping DecoderCounter drops the closure and stops sampling immediately.
    let video1 = watch.decoder(1);
    let calls1 = Arc::new(AtomicU64::new(0));
    let dropped1 = Arc::new(AtomicBool::new(false));
    {
        let calls = calls1.clone();
        let guard = DropFlag(dropped1.clone());
        video1.set_payload_source(move || {
            let _ = &guard;
            calls.fetch_add(1, Relaxed) * 125_000
        });
    }
    watch.session.state.lock().unwrap().tick(PERIOD, false);
    assert_eq!(calls1.load(Relaxed), 1);
    drop(video1);
    assert!(dropped1.load(Relaxed));
    watch.session.state.lock().unwrap().tick(PERIOD * 2, false);
    assert_eq!(calls1.load(Relaxed), 1);
    assert_eq!(
        watch
            .session
            .state
            .lock()
            .unwrap()
            .samples
            .back()
            .unwrap()
            .video_mbps,
        None
    );

    // Case 2: Replacing decoder retires old source even while old DecoderCounter is still held.
    let video2 = watch.decoder(2);
    let calls2 = Arc::new(AtomicU64::new(0));
    let dropped2 = Arc::new(AtomicBool::new(false));
    {
        let calls = calls2.clone();
        let guard = DropFlag(dropped2.clone());
        video2.set_payload_source(move || {
            let _ = &guard;
            calls.fetch_add(1, Relaxed) * 125_000
        });
    }
    watch.session.state.lock().unwrap().tick(PERIOD * 3, false);
    assert_eq!(calls2.load(Relaxed), 1);
    let video3 = watch.decoder(3);
    assert!(dropped2.load(Relaxed));
    // Late registration on stale DecoderCounter is ignored and dropped immediately.
    let stale_dropped = Arc::new(AtomicBool::new(false));
    {
        let guard = DropFlag(stale_dropped.clone());
        video2.set_payload_source(move || {
            let _ = &guard;
            panic!("stale decoder source must never be called")
        });
    }
    assert!(stale_dropped.load(Relaxed));
    watch.session.state.lock().unwrap().tick(PERIOD * 4, false);
    assert_eq!(calls2.load(Relaxed), 1);

    // Case 3: Replacing the WatchSession retires the previous session's video and audio readers.
    let dropped3 = Arc::new(AtomicBool::new(false));
    let calls3 = Arc::new(AtomicU64::new(0));
    {
        let calls = calls3.clone();
        let guard = DropFlag(dropped3.clone());
        video3.set_payload_source(move || {
            let _ = &guard;
            calls.fetch_add(1, Relaxed)
        });
    }
    let old_audio = watch.audio();
    let _new_watch = owner.begin(2);
    assert!(dropped3.load(Relaxed));
    old_audio.observe(|| panic!("closed session audio must not observe"));
    // Creating readers on a closed session yields inert handles.
    let closed_video = watch.decoder(99);
    let closed_dropped = Arc::new(AtomicBool::new(false));
    {
        let guard = DropFlag(closed_dropped.clone());
        closed_video.set_payload_source(move || {
            let _ = &guard;
            panic!("closed session video source must never be called")
        });
    }
    assert!(closed_dropped.load(Relaxed));
    let closed_audio = watch.audio();
    closed_audio.observe(|| panic!("closed session audio handle must be disabled"));
    assert_eq!(calls3.load(Relaxed), 0);
}

#[test]
fn audio_observation_keeps_latest_under_contention() {
    let mut audio_rate = AudioRate::default();
    let counter = audio_rate.attach(true, SessionClock::new(), Weak::new());
    let stop = Arc::new(AtomicBool::new(false));
    let total_writes = 50_000u64;

    let writer = {
        let counter = counter.clone();
        let stop = stop.clone();
        std::thread::spawn(move || {
            for i in 1..=total_writes {
                counter.observe(|| Some(i * 128));
            }
            stop.store(true, Release);
        })
    };

    let mut last_seen = None;
    while !stop.load(Acquire) {
        if let Some(mbps) = audio_rate.sample(Some(1.0)) {
            assert!(mbps.is_finite() && mbps >= 0.0);
        }
        if audio_rate.previous.is_some() {
            last_seen = audio_rate.previous;
        }
    }
    writer.join().unwrap();

    // After the writer stops, the final cumulative total must be visible without any lost update.
    // The loop above may have already consumed the final write and then sampled once more before
    // `stop` became visible, clearing `audio_rate.previous` to `None` as an idle gap.
    if last_seen != Some(total_writes * 128) {
        let _ = audio_rate.sample(Some(1.0));
        if audio_rate.previous.is_some() {
            last_seen = audio_rate.previous;
        }
    }
    assert_eq!(last_seen, Some(total_writes * 128));
    // One more sample with no new write leaves a gap instead of fake zero.
    assert_eq!(audio_rate.sample(Some(1.0)), None);
    assert_eq!(audio_rate.previous, None);
}

#[test]
fn intermittent_audio_recovery_measures_without_losing_the_recovery_second() {
    let (mut h, _) = with_decoder();
    let audio = attach_audio(&mut h, true);

    // Steady baseline at t=1s, steady rate at t=2s.
    audio.observe_at(secs(1_000), || Some(12_000));
    h.tick(secs(1_000), false);
    audio.observe_at(secs(2_000), || Some(24_000));
    h.tick(secs(2_000), false);
    assert!((h.samples.back().unwrap().audio_mbps.unwrap() - 0.096).abs() < 1e-10);

    // The live reader supplied a fresh total at the idle poll.
    audio.observe_at(secs(2_975), || Some(24_000));
    h.tick(secs(3_000), false);
    assert_eq!(h.samples.back().unwrap().audio_mbps, Some(0.0));

    // Normal 50 Hz recovery during (3s..4s): 50 packets from 3.02s to 4.00s (span 0.98s >= MIN_INTERVAL).
    for i in 1..=50u64 {
        audio.observe_at(secs(3_000 + i * 20), || Some(24_000 + i * 240));
    }
    h.tick(secs(4_000), false);
    let recovered = h.samples.back().unwrap().audio_mbps.unwrap();
    assert!((recovered - 0.096).abs() < 1e-10);

    // Next normal tick continues seamlessly from the updated 36_000 B baseline.
    audio.observe_at(secs(5_000), || Some(48_000));
    h.tick(secs(5_000), false);
    assert!((h.samples.back().unwrap().audio_mbps.unwrap() - 0.096).abs() < 1e-10);

    // Another missing second followed by a too-short burst (100ms < MIN_INTERVAL) must still re-baseline (None).
    h.tick(secs(6_000), false);
    assert_eq!(h.samples.back().unwrap().audio_mbps, None);
    audio.observe_at(secs(6_900), || Some(60_000));
    audio.observe_at(secs(7_000), || Some(72_000));
    h.tick(secs(7_000), false);
    assert_eq!(h.samples.back().unwrap().audio_mbps, None);
}

#[test]
fn sparse_audio_with_poll_requested_reconciles_without_starvation() {
    let (mut h, _) = with_decoder();
    let audio = attach_audio(&mut h, true);

    // Simulate a sparse 2.05s packet stream where the idle reader answers poll_requested()
    // with the live SDK consumer total just before each quiet tick.
    let packet_ms = [500u64, 2_550, 4_600, 6_650, 8_700];
    let mut total = 0u64;
    let mut pkt_idx = 0usize;

    // Initial baseline poll on enable at t=0.
    audio.observe_at(secs(0), || Some(total));
    for sec in 1..=10u64 {
        let tick_ms = sec * 1_000;
        let had_packet = pkt_idx < packet_ms.len() && packet_ms[pkt_idx] <= tick_ms;
        while pkt_idx < packet_ms.len() && packet_ms[pkt_idx] <= tick_ms {
            total += 80;
            audio.observe_at(secs(packet_ms[pkt_idx]), || Some(total));
            pkt_idx += 1;
        }
        if let Some(target) = h.audio.poll_target(secs(tick_ms - 25)) {
            target.poll.request();
            let mut fut = std::pin::pin!(audio.poll_requested());
            let waker = std::task::Waker::noop();
            let mut cx = std::task::Context::from_waker(waker);
            assert_eq!(fut.as_mut().poll(&mut cx), Poll::Ready(()));
            audio.observe_at(secs(tick_ms - 20), || Some(total));
        } else {
            assert!(had_packet);
        }
        h.tick(secs(tick_ms), false);
    }

    assert_eq!(h.samples.len(), 10);
    assert_eq!(h.samples.front().unwrap().audio_mbps, None);
    assert_eq!(pkt_idx, 5);
    let reconciled_bytes: f64 = h
        .samples
        .iter()
        .skip(1) // The first 80 bytes established the baseline.
        .map(|s| s.audio_mbps.unwrap() * (s.at - s.start) * 1_000_000.0 / 8.0)
        .sum();
    assert!((reconciled_bytes - 320.0).abs() < 1e-6);
    // Quiet ticks report true zero while packet ticks report 640 bps (0.00064 Mbps).
    assert_eq!(h.samples[1].audio_mbps, Some(0.0));
    assert!((h.samples[2].audio_mbps.unwrap() - 0.00064).abs() < 1e-10);
}

#[test]
fn audio_gap_does_not_forge_zero_and_tracks_discontinuity_separately_from_end() {
    let owner = PlaybackStats::default();
    let watch = owner.begin(1);
    let audio = watch.audio();
    watch
        .session
        .state
        .lock()
        .unwrap()
        .set_enabled(Duration::ZERO, true);
    let tick = |ms| {
        let mut h = watch.session.state.lock().unwrap();
        h.tick(secs(ms), false);
        h.samples.back().unwrap().audio_mbps
    };

    audio.observe_at(secs(1_000), || Some(12_000));
    assert_eq!(tick(1_000), None);
    audio.observe_at(secs(2_000), || Some(24_000));
    assert!((tick(2_000).unwrap() - 0.096).abs() < 1e-10);

    // Packet loss triggers Read::Gap without new bytes: must report None (not fake 0.0) and count the gap.
    audio.observe_gap();
    assert_eq!(tick(3_000), None);
    assert_eq!(owner.snapshot(1).unwrap().audio_gaps, 1);

    // Even if a poll returns the unchanged byte total in a gapped interval, zero must not be forged.
    audio.observe_at(secs(4_000), || Some(24_000));
    assert_eq!(tick(4_000), None);
    audio.observe_gap();
    audio.observe_at(secs(4_975), || Some(24_000));
    assert_eq!(tick(5_000), None);
    assert_eq!(owner.snapshot(1).unwrap().audio_gaps, 2);

    // Explicit publisher Read::End with no new bytes proves zero at the silence boundary.
    audio.observe_end(|| Some(24_000));
    assert_eq!(tick(6_000), Some(0.0));
    assert_eq!(owner.snapshot(1).unwrap().audio_gaps, 2);

    // Real frames arriving after a gap inside the same window still count received bytes accurately.
    audio.observe_gap();
    audio.observe_at(secs(6_200), || Some(24_240));
    audio.observe_at(secs(7_000), || Some(33_600));
    assert!((tick(7_000).unwrap() - 0.0768).abs() < 1e-10);
    assert_eq!(owner.snapshot(1).unwrap().audio_gaps, 3);
}

#[test]
fn audio_gaps_survive_finish_replacement_and_disabling_before_a_tick() {
    let owner = PlaybackStats::default();
    let watch = owner.begin(1);
    let audio = watch.audio();
    let count = || owner.snapshot(1).unwrap().audio_gaps;
    let sampling = |enabled| {
        let mut h = watch.session.state.lock().unwrap();
        h.set_enabled(watch.session.now(), enabled);
    };

    audio.observe_gap();
    sampling(true);
    assert_eq!(count(), 0);
    audio.observe_gap();
    audio.observe(|| Some(400));
    audio.finish(|| Some(400));
    audio.observe_gap();
    assert_eq!(count(), 1);

    let old = watch.audio();
    old.observe_gap();
    drop(old);
    let stale = watch.audio();
    let current = watch.audio();
    stale.observe_gap();
    assert_eq!(count(), 2);

    current.observe_gap();
    sampling(false);
    current.observe_gap();
    sampling(true);
    assert_eq!(count(), 3);
    current.observe_gap();
    current.observe_gap();
    {
        let mut h = watch.session.state.lock().unwrap();
        let next = h.deadline;
        h.tick(next, false);
        h.tick(next + PERIOD, true);
    }
    assert_eq!(count(), 5);
}

#[test]
fn final_payload_does_not_start_before_the_current_reader() {
    let owner = PlaybackStats::default();
    let watch = owner.begin(1);
    let old_video = watch.decoder(1);
    let old_audio = watch.audio();
    watch
        .session
        .state
        .lock()
        .unwrap()
        .set_enabled(Duration::ZERO, true);

    let before = watch.session.now().as_secs_f64();
    let video = watch.decoder(2);
    let audio = watch.audio();
    let after = watch.session.now().as_secs_f64();
    video.set_payload_source(|| 350);
    old_audio.finish(|| Some(400));
    old_video.finish();
    audio.finish(|| Some(240));
    video.finish();

    let snap = owner.snapshot(1).unwrap();
    for end in [snap.final_video.unwrap(), snap.final_audio.unwrap()] {
        assert_eq!(end.generation, 2);
        assert!((before..=after).contains(&end.start));
        assert!(end.at >= end.start);
    }
}

#[test]
fn mid_window_finish_preserves_final_totals_without_forging_full_second_rates() {
    let owner = PlaybackStats::default();
    let watch = owner.begin(1);
    let video = watch.decoder(1);
    let (v_bytes, v_read) = live_source(0);
    video.set_payload_source(v_read);
    let audio = watch.audio();

    {
        let mut h = watch.session.state.lock().unwrap();
        h.set_enabled(Duration::ZERO, true);
        v_bytes.store(250_000, Relaxed);
        audio.observe_at(secs(1_000), || Some(12_000));
        h.tick(secs(1_000), false);
        v_bytes.store(500_000, Relaxed);
        audio.observe_at(secs(2_000), || Some(24_000));
        h.tick(secs(2_000), false);
    }

    // Both tracks receive partial-second tail payload and finish cleanly before tick 3.
    v_bytes.store(700_000, Relaxed);
    video.finish();
    audio.finish(|| Some(33_600));

    {
        let mut h = watch.session.state.lock().unwrap();
        h.tick(secs(3_000), false);
        let s3 = h.samples.back().unwrap();
        // Partial final window never forges a full-second rate.
        assert_eq!((s3.video_mbps, s3.audio_mbps), (None, None));
    }

    let snap = owner.snapshot(1).unwrap();
    let fv = snap.final_video.expect("video final total preserved");
    let fa = snap.final_audio.expect("audio final total preserved");
    assert_eq!((fv.generation, fv.bytes, fv.start), (1, 700_000, 2.0));
    assert!(fv.at >= fv.start);
    assert_eq!((fa.generation, fa.bytes, fa.start), (1, 33_600, 2.0));
    assert!(fa.at >= fa.start);

    // Attaching a new generation clears old final totals; a late finish on stale handles is ignored.
    let video2 = watch.decoder(2);
    let (v2_bytes, v2_read) = live_source(50);
    video2.set_payload_source(v2_read);
    let audio2 = watch.audio();
    video.finish();
    audio.finish(|| Some(999_999));
    let snap = owner.snapshot(1).unwrap();
    assert_eq!(snap.final_video, None);
    assert_eq!(snap.final_audio, None);
    drop((v2_bytes, audio2));
}

#[test]
fn disable_reopen_rejects_inflight_stale_audio_writes() {
    let owner = PlaybackStats::default();
    let watch = owner.begin(1);
    let audio = watch.audio();

    let mut h = watch.session.state.lock().unwrap();
    h.set_enabled(Duration::ZERO, true);
    audio.observe_at(secs(1_000), || Some(12_000));
    h.tick(secs(1_000), false);
    audio.observe_at(secs(2_000), || Some(24_000));
    h.tick(secs(2_000), false);

    // Simulate a reader thread that observed the pre-disable epoch and stalled before committing.
    let stale_epoch = audio.obs.enable_epoch.load(Acquire);
    assert_ne!(stale_epoch, 0);

    h.set_enabled(secs(2_000), false);
    h.set_enabled(secs(12_000), true);
    assert_ne!(audio.obs.enable_epoch.load(Acquire), stale_epoch);

    // Late commit with the pre-disable epoch must be rejected without bumping obs_seq or bytes.
    assert!(
        !audio
            .obs
            .store_for_epoch(stale_epoch, Some(24_000), duration_ns(secs(2_000)))
    );

    // Next tick sees no valid post-reopen observation yet (None), and subsequent live reads have no spike.
    h.tick(secs(13_000), false);
    assert_eq!(h.samples.back().unwrap().audio_mbps, None);
    audio.observe_at(secs(14_000), || Some(156_000));
    h.tick(secs(14_000), false);
    assert_eq!(h.samples.back().unwrap().audio_mbps, None);
    audio.observe_at(secs(15_000), || Some(168_000));
    h.tick(secs(15_000), false);
    assert!((h.samples.back().unwrap().audio_mbps.unwrap() - 0.096).abs() < 1e-10);
}

#[test]
fn late_tick_avoids_short_catchup_window_and_filters_sub_threshold_intervals() {
    let (mut h, video) = with_decoder();
    let (v_bytes, v_read) = live_source(0);
    video.set_payload_source(v_read);
    let audio = attach_audio(&mut h, true);

    v_bytes.store(250_000, Relaxed);
    audio.observe_at(secs(1_000), || Some(12_000));
    h.tick(secs(1_000), false);

    // Tick arrives 999ms late (elapsed = 1.999s, skipped = 0): rate is exact, and the next
    // deadline is re-phased to now + 1s rather than 1ms later.
    v_bytes.store(250_000 + 499_750, Relaxed);
    audio.observe_at(secs(2_999), || Some(12_000 + 23_988));
    h.tick(secs(2_999), false);
    let late = h.samples.back().unwrap();
    assert!((late.video_mbps.unwrap() - 2.0).abs() < 1e-9);
    assert!((late.audio_mbps.unwrap() - 0.096).abs() < 1e-9);
    assert_eq!(h.deadline, secs(3_999));

    // A call 1ms later is before the re-phased deadline and does nothing.
    v_bytes.store(250_000 + 499_750 + 16_667, Relaxed);
    audio.observe_at(secs(3_000), || Some(12_000 + 23_988 + 240));
    h.tick(secs(3_000), false);
    assert_eq!(h.samples.len(), 2);

    // Even if a forced short interval (< MIN_INTERVAL) reaches tick(), it leaves a gap instead of spiking.
    h.deadline = secs(3_050);
    h.tick(secs(3_050), false);
    let short = h.samples.back().unwrap();
    assert_eq!((short.video_mbps, short.audio_mbps), (None, None));
}

#[test]
fn video_only_session_tracks_absent_audio_and_independent_audio_generations() {
    let owner = PlaybackStats::default();
    let watch = owner.begin(1);
    let video = watch.decoder(1);
    let (v_bytes, v_read) = live_source(0);
    video.set_payload_source(v_read);

    {
        let mut h = watch.session.state.lock().unwrap();
        h.set_enabled(Duration::ZERO, true);
        v_bytes.store(250_000, Relaxed);
        h.tick(secs(1_000), false);
        let s = h.samples.back().unwrap();
        assert!((s.video_mbps.unwrap() - 2.0).abs() < 1e-10);
        assert_eq!(s.audio_mbps, None);
        assert_eq!(s.codec_generation, Some(1));
        assert_eq!(s.audio_generation, None);
    }

    // Attaching and replacing audio advances audio_generation while keeping codec_generation intact.
    let a1 = watch.audio();
    {
        let mut h = watch.session.state.lock().unwrap();
        a1.observe_at(secs(2_000), || Some(1_000));
        v_bytes.store(500_000, Relaxed);
        h.tick(secs(2_000), false);
        assert_eq!(h.samples.back().unwrap().audio_generation, Some(1));
    }
    let a2 = watch.audio();
    {
        let mut h = watch.session.state.lock().unwrap();
        a2.observe_at(secs(3_000), || Some(500));
        v_bytes.store(750_000, Relaxed);
        h.tick(secs(3_000), false);
        let s = h.samples.back().unwrap();
        assert_eq!(s.codec_generation, Some(1));
        assert_eq!(s.audio_generation, Some(2));
        assert!((s.video_mbps.unwrap() - 2.0).abs() < 1e-10);
        assert_eq!(s.audio_mbps, None);
    }

    // Dropping WatchSession stops playback sampling and retires both video and audio handles.
    drop(watch);
    assert!(owner.snapshot(1).is_none());
    a2.observe(|| panic!("stopped session audio handle must be retired"));
    drop((a1, video));
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn sleep_aware_clock_is_available_and_monotonic() {
    let t1 = sleep_aware_time().expect("sleep-aware clock available on Linux/macOS");
    std::thread::sleep(Duration::from_millis(5));
    let t2 = sleep_aware_time().expect("sleep-aware clock available on Linux/macOS");
    assert!(t2 >= t1);
}

#[test]
fn enabling_sampling_wakes_a_pending_reader_after_a_toggle() {
    struct Signal(AtomicBool);
    impl std::task::Wake for Signal {
        fn wake(self: Arc<Self>) {
            self.0.store(true, Release);
        }
    }
    let mut rate = AudioRate::default();
    let audio = rate.attach(false, SessionClock::new(), Weak::new());
    let signal = Arc::new(Signal(AtomicBool::new(false)));
    let waker = Waker::from(signal.clone());
    let mut cx = std::task::Context::from_waker(&waker);
    for _ in 0..2 {
        let mut pending = std::pin::pin!(audio.poll_requested());
        assert!(pending.as_mut().poll(&mut cx).is_pending());
        rate.set_enabled(false);
        assert!(!signal.0.load(Acquire));
        rate.set_enabled(true);
        assert!(signal.0.swap(false, AcqRel));
        assert!(pending.as_mut().poll(&mut cx).is_ready());
    }
}

#[test]
fn window_observer_reports_gaps_errors_late_audio_and_render_evidence() {
    let owner = PlaybackStats::default();
    let watch = owner.begin(7);
    let events = Arc::new(std::sync::Mutex::new(Vec::<WindowEvent>::new()));
    let sink = events.clone();
    watch.set_window_observer(move |event| sink.lock().unwrap().push(event));

    let video = watch.decoder(1);
    let (v_bytes, v_read) = live_source(0);
    video.set_payload_source(v_read);
    let audio = watch.audio();

    // Prime sampling enabled at t=0.
    {
        let mut h = watch.session.state.lock().unwrap();
        h.set_enabled(Duration::ZERO, true);
        v_bytes.store(100_000, Relaxed);
        audio.observe_at(secs(1_000), || Some(10_000));
        audio.observe_audio_stats(50, 0);
        audio.observe_underruns(0);
        h.tick(secs(1_000), false);
    }

    // Window 2: foreground active, decoded frames, gap, decode error, late frames, audio error & underrun.
    video.decoded();
    video.decoded();
    video.gap();
    video.decode_error();
    video.late(3);
    owner.accepted(7, 1, 1);
    v_bytes.store(220_000, Relaxed);
    audio.observe_at(secs(2_000), || Some(22_000));
    audio.observe_audio_stats(100, 2);
    audio.observe_underruns(1);
    {
        let mut h = watch.session.state.lock().unwrap();
        h.report_render_state_at(secs(1_900), RenderState::Available);
        h.tick(secs(2_000), false);
    }

    // Window 3: explicit background report.
    owner.report_render_state(7, RenderState::Background);
    v_bytes.store(320_000, Relaxed);
    audio.observe_at(secs(3_000), || Some(32_000));
    {
        let mut h = watch.session.state.lock().unwrap();
        h.tick(secs(3_000), false);
    }

    // Stopping sampling emits a SamplingStopped reset.
    {
        let mut h = watch.session.state.lock().unwrap();
        h.set_enabled(secs(4_000), false);
    }

    let recorded = events.lock().unwrap();
    let windows: Vec<&WindowObservation> = recorded
        .iter()
        .filter_map(|e| match e {
            WindowEvent::Window(obs) => Some(obs),
            WindowEvent::Reset(_) => None,
        })
        .collect();
    assert!(windows.len() >= 3);
    let w2 = windows[1];
    assert_eq!(w2.video_decoded_delta, Some(2));
    assert_eq!(w2.video_gaps_delta, 1);
    assert_eq!(w2.video_errors_delta, 1);
    assert_eq!(w2.video_late_delta, Some(3));
    assert_eq!(w2.video_ui_delta, Some(1));
    assert!(w2.video_mbps.is_some());
    assert_eq!(w2.audio_frames_delta, Some(50));
    assert_eq!(w2.audio_errors_delta, 2);
    assert_eq!(w2.audio_underruns_delta, 1);
    assert_eq!(w2.render_state, RenderState::Available);

    let w3 = windows[2];
    assert_eq!(w3.render_state, RenderState::Background);

    assert!(
        recorded
            .iter()
            .any(|e| matches!(e, WindowEvent::Reset(WindowReset::SamplingStopped)))
    );
}

#[test]
fn audio_lifetime_totals_do_not_replay_across_toggle_or_interruption() {
    let owner = PlaybackStats::default();
    let watch = owner.begin(8);
    let events = Arc::new(std::sync::Mutex::new(Vec::<WindowEvent>::new()));
    let sink = events.clone();
    watch.set_window_observer(move |event| sink.lock().unwrap().push(event));

    let audio = watch.audio();
    {
        let mut h = watch.session.state.lock().unwrap();
        h.set_enabled(Duration::ZERO, true);
        // Baseline window establishes initial nonzero lifetime counts without replaying them.
        audio.observe_at(secs(1_000), || Some(10_000));
        audio.observe_audio_stats(50, 2);
        audio.observe_underruns(4);
        h.tick(secs(1_000), false);

        // Disable then re-enable sampling with unchanged cumulative totals (errors=2, underruns=4).
        h.set_enabled(secs(1_500), false);
        h.set_enabled(secs(2_000), true);
        audio.observe_at(secs(3_000), || Some(20_000));
        audio.observe_audio_stats(100, 2);
        audio.observe_underruns(4);
        h.tick(secs(3_000), false);

        // Subsequent single increment must count exactly once.
        audio.observe_at(secs(4_000), || Some(30_000));
        audio.observe_audio_stats(150, 3);
        audio.observe_underruns(5);
        h.tick(secs(4_000), false);

        // Simulated interruption (sleep/gap) resets baselines without replaying unchanged totals.
        h.tick(secs(10_000), true);
        audio.observe_at(secs(11_000), || Some(40_000));
        audio.observe_audio_stats(200, 3);
        audio.observe_underruns(5);
        h.tick(secs(11_000), false);

        // One more real increment after interruption counts exactly once.
        audio.observe_at(secs(12_000), || Some(50_000));
        audio.observe_audio_stats(250, 4);
        audio.observe_underruns(6);
        h.tick(secs(12_000), false);
    }

    let recorded = events.lock().unwrap();
    let windows: Vec<&WindowObservation> = recorded
        .iter()
        .filter_map(|e| match e {
            WindowEvent::Window(obs) => Some(obs),
            WindowEvent::Reset(_) => None,
        })
        .collect();
    assert_eq!(windows.len(), 5);
    // Window 0 (initial baseline): zero replayed errors/underruns.
    assert_eq!(windows[0].audio_errors_delta, 0);
    assert_eq!(windows[0].audio_underruns_delta, 0);
    assert_eq!(windows[0].audio_underruns_total, 0);
    // Window 1 (post disable/enable baseline): unchanged lifetime counts do NOT replay.
    assert_eq!(windows[1].audio_errors_delta, 0);
    assert_eq!(windows[1].audio_underruns_delta, 0);
    assert_eq!(windows[1].audio_underruns_total, 0);
    // Window 2 (single real increment): counts once.
    assert_eq!(windows[2].audio_errors_delta, 1);
    assert_eq!(windows[2].audio_underruns_delta, 1);
    assert_eq!(windows[2].audio_underruns_total, 1);
    // Window 3 (post-interruption baseline): unchanged lifetime counts do NOT replay.
    assert_eq!(windows[3].audio_errors_delta, 0);
    assert_eq!(windows[3].audio_underruns_delta, 0);
    assert_eq!(windows[3].audio_underruns_total, 1);
    // Window 4 (single real increment after interruption): counts once.
    assert_eq!(windows[4].audio_errors_delta, 1);
    assert_eq!(windows[4].audio_underruns_delta, 1);
    assert_eq!(windows[4].audio_underruns_total, 2);
}

#[test]
fn track_replacement_emits_immediate_reset_without_disturbing_other_track_rate() {
    let owner = PlaybackStats::default();
    let watch = owner.begin(9);
    let events = Arc::new(std::sync::Mutex::new(Vec::<WindowEvent>::new()));
    let sink = events.clone();
    watch.set_window_observer(move |event| sink.lock().unwrap().push(event));

    let video1 = watch.decoder(1);
    let (v1_bytes, v1_read) = live_source(0);
    video1.set_payload_source(v1_read);
    let audio1 = watch.audio();

    {
        let mut h = watch.session.state.lock().unwrap();
        h.set_enabled(Duration::ZERO, true);
        v1_bytes.store(100_000, Relaxed);
        audio1.observe_at(secs(1_000), || Some(10_000));
        h.tick(secs(1_000), false);
    }

    // Replacing video decoder emits TrackReplaced immediately (before next 1s tick)
    // while preserving the existing audio rate baseline.
    let _video2 = watch.decoder(2);
    assert!(matches!(
        events.lock().unwrap().last(),
        Some(WindowEvent::Reset(WindowReset::TrackReplaced))
    ));

    audio1.observe_at(secs(2_000), || Some(22_000));
    {
        let mut h = watch.session.state.lock().unwrap();
        h.tick(secs(2_000), false);
    }
    let last_window = events
        .lock()
        .unwrap()
        .iter()
        .rev()
        .find_map(|e| match e {
            WindowEvent::Window(obs) => Some(*obs),
            WindowEvent::Reset(_) => None,
        })
        .unwrap();
    assert!(
        last_window.audio_mbps.is_some(),
        "audio rate baseline must survive video decoder replacement"
    );

    // Replacing audio reader also emits TrackReplaced immediately.
    let _audio2 = watch.audio();
    assert!(matches!(
        events.lock().unwrap().last(),
        Some(WindowEvent::Reset(WindowReset::TrackReplaced))
    ));
}

#[test]
fn render_heartbeat_ttl_cannot_span_two_consecutive_windows_and_preserves_unavailable() {
    let owner = PlaybackStats::default();
    let watch = owner.begin(10);
    let events = Arc::new(std::sync::Mutex::new(Vec::<WindowEvent>::new()));
    let sink = events.clone();
    watch.set_window_observer(move |event| sink.lock().unwrap().push(event));

    {
        let mut h = watch.session.state.lock().unwrap();
        h.set_enabled(Duration::ZERO, true);
        // Uncertain visibility reports Unavailable and never promotes to Available.
        h.report_render_state_at(secs(500), RenderState::Unavailable);
        h.tick(secs(1_000), false);

        // Foreground heartbeat at t=1.2s is fresh at t=2.0s (800ms < 950ms),
        // then expired at t=3.0s (1800ms >= 950ms), so stopped updates can NEVER span 2 windows.
        h.report_render_state_at(secs(1_200), RenderState::Available);
        h.tick(secs(2_000), false);
        h.tick(secs(3_000), false);
    }

    let recorded = events.lock().unwrap();
    let states: Vec<RenderState> = recorded
        .iter()
        .filter_map(|e| match e {
            WindowEvent::Window(obs) => Some(obs.render_state),
            WindowEvent::Reset(_) => None,
        })
        .collect();
    assert_eq!(
        states,
        vec![
            RenderState::Unavailable,
            RenderState::Available,
            RenderState::Background,
        ]
    );
}

#[test]
fn delayed_tick_shortened_followup_cannot_reuse_single_foreground_heartbeat() {
    let owner = PlaybackStats::default();
    let watch = owner.begin(11);
    let events = Arc::new(std::sync::Mutex::new(Vec::<WindowEvent>::new()));
    let sink = events.clone();
    watch.set_window_observer(move |event| sink.lock().unwrap().push(event));

    let video = watch.decoder(1);
    {
        let mut h = watch.session.state.lock().unwrap();
        h.set_enabled(Duration::ZERO, true);
        // Single foreground heartbeat right before a late first tick at 1100 ms.
        video.decoded();
        video.decoded();
        h.report_render_state_at(secs(1_090), RenderState::Available);
        h.tick(secs(1_100), false);

        // Next tick fires on schedule at 2000 ms (shortened 900 ms interval; heartbeat age is
        // only 910 ms < 950 ms, but no new foreground heartbeat arrived since the first tick).
        video.decoded();
        video.decoded();
        h.tick(secs(2_000), false);

        // Once a fresh foreground heartbeat arrives inside (2000 ms, 3000 ms], rendering is
        // graded Available again.
        video.decoded();
        h.report_render_state_at(secs(2_900), RenderState::Available);
        h.tick(secs(3_000), false);
    }

    let recorded = events.lock().unwrap();
    let windows: Vec<&WindowObservation> = recorded
        .iter()
        .filter_map(|e| match e {
            WindowEvent::Window(obs) => Some(obs),
            WindowEvent::Reset(_) => None,
        })
        .collect();
    assert_eq!(windows.len(), 3);
    assert_eq!(windows[0].render_state, RenderState::Available);
    assert_eq!(windows[1].render_state, RenderState::Background);
    assert_eq!(windows[2].render_state, RenderState::Available);
}
