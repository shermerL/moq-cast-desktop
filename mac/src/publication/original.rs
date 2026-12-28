//! Resolve the selected source and its pixel geometry in the same snapshot.
//! A window can move between displays after the picker closes.

use super::{Failure, Selection};
use block2::RcBlock;
use moq_video::capture::{DisplaySelection, Source};
use objc2::AnyThread;
use objc2_foundation::{NSArray, NSError};
use objc2_screen_capture_kit::{SCContentFilter, SCShareableContent};
use std::sync::Mutex;
use std::time::Duration;

pub(super) async fn resolve(selection: Selection) -> Result<(Source, (u32, u32)), Failure> {
    // ScreenCaptureKit's window filter requires an initialized window server
    // connection, even when this code runs outside an AppKit event loop.
    objc2_core_graphics::CGMainDisplayID();
    let (tx, rx) = tokio::sync::oneshot::channel();
    {
        // Only the source ID and dimensions leave the framework callback.
        let tx = Mutex::new(Some(tx));
        let handler = RcBlock::new(move |content: *mut SCShareableContent, _: *mut NSError| {
            let Some(tx) = tx.lock().unwrap().take() else {
                return;
            };
            // SAFETY: ScreenCaptureKit keeps a non-null listing alive for this callback.
            let resolved = unsafe { content.as_ref() }.and_then(|list| lookup(list, &selection));
            let _ = tx.send(resolved);
        });
        unsafe { SCShareableContent::getShareableContentWithCompletionHandler(&handler) };
    }
    tokio::time::timeout(Duration::from_secs(5), rx)
        .await
        .ok()
        .and_then(Result::ok)
        .flatten()
        .ok_or_else(Failure::source_unavailable)
}

fn lookup(list: &SCShareableContent, selection: &Selection) -> Option<(Source, (u32, u32))> {
    let (source, filter) = match *selection {
        Selection::Display { display_id, .. } => {
            let displays = unsafe { list.displays() };
            // The capture backend addresses a display by its current index.
            let index = (0..displays.count()).find(
                |&index| unsafe { displays.objectAtIndex(index).displayID() } == display_id,
            )?;
            let display = displays.objectAtIndex(index);
            let filter = unsafe {
                SCContentFilter::initWithDisplay_excludingWindows(
                    SCContentFilter::alloc(),
                    &display,
                    &NSArray::new(),
                )
            };
            (
                Source::Display(DisplaySelection::new(index.to_string())),
                filter,
            )
        }
        Selection::Window { window_id, .. } => {
            let windows = unsafe { list.windows() };
            let window = (0..windows.count())
                .map(|i| windows.objectAtIndex(i))
                .find(|window| unsafe {
                    window.windowID() == window_id
                        && window.isOnScreen()
                        && window.windowLayer() == 0
                })?;
            let filter = unsafe {
                SCContentFilter::initWithDesktopIndependentWindow(SCContentFilter::alloc(), &window)
            };
            (Source::Window(window_id.to_string()), filter)
        }
    };
    let points = unsafe { filter.contentRect() }.size;
    let scale = unsafe { filter.pointPixelScale() };
    Some((source, pixels(points.width, points.height, scale)?))
}

fn pixels(width: f64, height: f64, scale: f32) -> Option<(u32, u32)> {
    if !scale.is_finite() || scale <= 0.0 {
        return None;
    }
    let even = |points: f64| {
        let px = points * f64::from(scale);
        (2.0..=f64::from(u32::MAX))
            .contains(&px)
            .then_some((px as u32) & !1)
    };
    Some((even(width)?, even(height)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scales_points_before_aligning_for_chroma() {
        assert_eq!(pixels(1280.0, 800.0, 2.0), Some((2560, 1600)));
        assert_eq!(pixels(1710.0, 1107.0, 2.0), Some((3420, 2214)));
        assert_eq!(pixels(1080.0, 1920.0, 1.0), Some((1080, 1920)));
        assert_eq!(pixels(641.0, 401.0, 1.0), Some((640, 400)));
        assert_eq!(pixels(0.0, 800.0, 2.0), None);
        assert_eq!(pixels(640.0, 400.0, f32::NAN), None);
    }
}
