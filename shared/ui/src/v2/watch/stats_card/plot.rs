//! Fixed 60-second charts. Each line breaks at gaps in its own observations.
use super::{Labels, Palette, Series};
use egui::{Align2, Color32, FontId, Painter, Pos2, Rect, Shape, Stroke, pos2, vec2};
use moqcast_playback_stats::{MarkKind, Sample, StatsSnapshot};

#[derive(Clone, Copy)]
pub(super) struct Colors {
    pub decoded: Color32,
    pub ui: Color32,
    rebuild: Color32,
}

impl Colors {
    pub(super) fn new(dark: bool) -> Self {
        if dark {
            Self {
                decoded: Color32::from_rgb(96, 165, 250),
                ui: Color32::from_rgb(245, 158, 11),
                rebuild: Color32::from_rgb(167, 139, 250),
            }
        } else {
            Self {
                decoded: Color32::from_rgb(37, 99, 235),
                ui: Color32::from_rgb(217, 119, 6),
                rebuild: Color32::from_rgb(124, 58, 237),
            }
        }
    }
}

fn x(rect: Rect, now: f64, at: f64) -> f32 {
    rect.right() + ((at - now) / 60.0) as f32 * rect.width()
}

fn gap(paint: &Painter, plot: Rect, left: f32, right: f32, p: Palette, t: Labels) {
    let r = Rect::from_min_max(pos2(left, plot.top()), pos2(right, plot.bottom())).intersect(plot);
    if r.width() < 1.0 {
        return;
    }
    let clipped = paint.with_clip_rect(r);
    clipped.rect_filled(r, 0, p.canvas);
    let mut from = r.left() - r.height();
    while from < r.right() {
        clipped.line_segment(
            [pos2(from, r.bottom()), pos2(from + r.height(), r.top())],
            Stroke::new(0.7, p.border),
        );
        from += 10.0;
    }
    if r.width() > 42.0 {
        clipped.text(
            r.center_top() + vec2(0.0, 2.0),
            Align2::CENTER_TOP,
            t.get("缺测", "Missing"),
            FontId::proportional(10.0),
            p.muted,
        );
    }
}

#[derive(Clone, Copy)]
pub(super) enum Chart {
    Frames,
    Payload,
}

impl Chart {
    fn series(self) -> [Series; 2] {
        match self {
            Self::Frames => [Series::Decoded, Series::Ui],
            Self::Payload => [Series::Video, Series::Audio],
        }
    }

    fn limits(self, samples: &[Sample]) -> [f64; 2] {
        let [left, right] = self.series().map(|series| {
            samples
                .iter()
                .filter_map(|s| series.value(s))
                .fold(0.0_f64, f64::max)
        });
        match self {
            Self::Frames => [((left.max(right) / 15.0).ceil() * 15.0).max(30.0); 2],
            Self::Payload => [
                left.ceil().max(1.0),
                ((right * 10.0).ceil() / 10.0).max(0.1),
            ],
        }
    }
}

fn background(paint: &Painter, r: Rect, data: &StatsSnapshot, p: Palette, t: Labels, chart: Chart) {
    // Draw the complement of observed intervals. This includes unsampled time before opt-in.
    let mut previous = r.left();
    for s in &data.samples {
        if chart
            .series()
            .iter()
            .any(|series| series.value(s).is_some())
        {
            let start = x(r, data.now, s.start);
            gap(paint, r, previous, start, p, t);
            previous = x(r, data.now, s.at).max(previous);
        }
    }
    gap(paint, r, previous, r.right(), p, t);
    for seconds in [0.0, 15.0, 30.0, 45.0, 60.0] {
        let at = x(r, data.now, data.now - seconds);
        paint.line_segment(
            [pos2(at, r.top()), pos2(at, r.bottom())],
            Stroke::new(0.7, p.border),
        );
    }
}

fn segments(samples: &[Sample], series: Series, mut draw: impl FnMut(&[(f64, f64)])) {
    let mut points = Vec::with_capacity(samples.len());
    let mut previous: Option<&Sample> = None;
    for sample in samples {
        let active = series.value(sample);
        if active.is_none()
            || previous.is_some_and(|last| {
                (if series == Series::Audio {
                    last.audio_generation != sample.audio_generation
                } else {
                    last.codec_generation != sample.codec_generation
                }) || last.at != sample.start
            })
        {
            if !points.is_empty() {
                draw(&points);
            }
            points.clear();
        }
        if let Some(v) = active {
            points.push((sample.at, v));
        }
        previous = Some(sample);
    }
    if !points.is_empty() {
        draw(&points);
    }
}

pub(super) fn rates(
    paint: &Painter,
    r: Rect,
    data: &StatsSnapshot,
    chart: Chart,
    visible: [bool; 2],
    c: Colors,
    (p, t): (Palette, Labels),
) {
    background(paint, r, data, p, t, chart);
    let limits = chart.limits(&data.samples);
    let base = r.bottom() - 4.0;
    let y = |fraction: f64| base - fraction as f32 * (base - r.top() - 3.0);
    for fraction in [0.0, 0.5, 1.0] {
        let at = y(fraction);
        paint.line_segment(
            [pos2(r.left(), at), pos2(r.right(), at)],
            Stroke::new(0.7, p.border),
        );
        for (i, series) in chart.series().into_iter().enumerate() {
            let value = limits[i] * fraction;
            let (text, color) = match chart {
                Chart::Frames if i == 1 => continue,
                Chart::Frames => (value.to_string(), p.muted),
                Chart::Payload => (
                    format!("{value:.2}")
                        .trim_end_matches('0')
                        .trim_end_matches('.')
                        .to_owned(),
                    series.color(c),
                ),
            };
            let (x, align) = if i == 0 {
                (r.left() - 3.0, Align2::RIGHT_CENTER)
            } else {
                (r.right() + 3.0, Align2::LEFT_CENTER)
            };
            paint.text(pos2(x, at), align, text, FontId::monospace(9.5), color);
        }
    }
    let clipped = paint.with_clip_rect(r);
    // Draw the dashed curve last so coincident readings remain legible.
    let order = match chart {
        Chart::Frames => [1, 0],
        Chart::Payload => [0, 1],
    };
    for i in order {
        if !visible[i] {
            continue;
        }
        let series = chart.series()[i];
        let color = series.color(c);
        let dashed = series.dashed();
        let stroke = Stroke::new(if dashed { 1.7 } else { 2.5 }, color);
        segments(&data.samples, series, |series| {
            let pts: Vec<Pos2> = series
                .iter()
                .map(|(at, v)| pos2(x(r, data.now, *at), y(*v / limits[i])))
                .collect();
            if pts.len() >= 2 {
                if dashed {
                    clipped.extend(Shape::dashed_line(&pts, stroke, 4.0, 3.0));
                } else {
                    clipped.add(Shape::line(pts.clone(), stroke));
                }
            }
            for (pos, (_, v)) in pts.iter().zip(series) {
                if pts.len() == 1 || *v == 0.0 {
                    clipped.circle_filled(*pos, if dashed { 1.6 } else { 2.5 }, color);
                }
            }
        });
    }
}

pub(super) fn markers(
    paint: &Painter,
    r: Rect,
    data: &StatsSnapshot,
    cursor: Option<f64>,
    colors: Colors,
    p: Palette,
) {
    let clipped = paint.with_clip_rect(r);
    for m in &data.marks {
        let px = x(r, data.now, m.at);
        let color = match m.kind {
            MarkKind::User => p.accent,
            MarkKind::DecoderChanged => colors.rebuild,
        };
        clipped.extend(Shape::dashed_line(
            &[pos2(px, r.top()), pos2(px, r.bottom())],
            Stroke::new(1.25, color),
            4.0,
            3.0,
        ));
    }
    if let Some(at) = cursor {
        let px = x(r, data.now, at);
        clipped.line_segment(
            [pos2(px, r.top()), pos2(px, r.bottom())],
            Stroke::new(1.25, p.accent),
        );
    }
}

pub(super) fn time_labels(paint: &Painter, r: Rect, p: Palette) {
    for (sec, label, align) in [
        (60.0, "−60s", Align2::LEFT_TOP),
        (45.0, "−45", Align2::CENTER_TOP),
        (30.0, "−30", Align2::CENTER_TOP),
        (15.0, "−15", Align2::CENTER_TOP),
        (0.0, "0s", Align2::RIGHT_TOP),
    ] {
        paint.text(
            pos2(x(r, 0.0, -sec), r.bottom() + 2.0),
            align,
            label,
            FontId::monospace(10.0),
            p.muted,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rates_break_on_unmeasured_time_and_decoder_replacement_but_retain_observed_zero() {
        let make = |start, at, rate, generation| Sample {
            start,
            at,
            decoded_fps: rate,
            ui_fps: rate,
            audio_mbps: rate.map(|r| r / 300.0),
            video_mbps: rate.map(|r| r / 10.0),
            codec_generation: Some(generation),
            audio_generation: Some(1),
        };
        let history = [
            make(1.0, 2.0, Some(30.0), 1),
            make(2.0, 3.0, Some(0.0), 1),
            make(3.0, 8.0, None, 1),
            make(8.0, 9.0, Some(30.0), 1),
            make(9.0, 10.0, Some(31.0), 2),
            make(15.0, 16.0, Some(28.0), 2),
        ];
        let mut observed = Vec::new();
        segments(&history, Series::Ui, |path| observed.push(path.to_vec()));
        assert_eq!(
            observed,
            vec![
                vec![(2.0, 30.0), (3.0, 0.0)],
                vec![(9.0, 30.0)],
                vec![(10.0, 31.0)],
                vec![(16.0, 28.0)]
            ]
        );
        assert_eq!(
            super::super::sample_at(&history, 6.0).unwrap().decoded_fps,
            None
        );
        assert_eq!(Chart::Payload.limits(&history), [4.0, 0.2]);
        let mut audio = vec![];
        segments(&history, Series::Audio, |path| audio.push(path.len()));
        assert_eq!(audio, [2, 2, 1]);
        let mut replaced = history;
        replaced[4].audio_generation = Some(2);
        audio.clear();
        segments(&replaced, Series::Audio, |path| audio.push(path.len()));
        assert_eq!(audio, [2, 1, 1, 1]);
        assert!(super::super::sample_at(&history, 12.0).is_none());
        assert!(super::super::sample_at(&history, 0.5).is_none());
        assert_eq!(
            super::super::sample_at(&history, 3.0).unwrap().ui_fps,
            Some(0.0)
        );
    }
}
