//! Only the rendering thread touches the PDF. Each open gets its own channels.
use super::page_text::PageText;
use super::pdf::{Document, Error};
use eframe::egui::{self, Color32, Rect, emath::RectTransform, pos2, vec2};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, SyncSender, TryRecvError, sync_channel};

pub(super) struct Page {
    pub(super) number: usize,
    pub(super) count: usize,
    pub(super) text: Option<PageText>,
    pub(super) original: std::sync::Arc<egui::ColorImage>,
    size: egui::Vec2,
    tiles: Vec<(Rect, egui::TextureHandle)>,
}

struct Rendered {
    number: usize,
    count: usize,
    image: egui::ColorImage,
    text: Option<PageText>,
}

pub(super) struct Renderer {
    requests: SyncSender<usize>,
    replies: Receiver<Result<Rendered, Error>>,
    pending: Option<usize>,
    pub(super) target: usize,
}

impl Page {
    fn upload(ctx: &egui::Context, rendered: Rendered) -> Result<Self, Error> {
        let [width, height] = rendered.image.size;
        let size = vec2(width as f32, height as f32);
        let limit = ctx.input(|i| i.max_texture_side);
        let upload = |image| ctx.load_texture("pdf-page", image, egui::TextureOptions::LINEAR);
        let original = std::sync::Arc::new(rendered.image);
        let mut tiles = Vec::new();
        if width.max(height) <= limit {
            tiles.push((super::UNIT, upload(original.clone())));
        } else {
            // Some contexts cap textures at 2048. Split only the display texture so
            // a wide page keeps the same pixels and annotation coordinates.
            if limit < 1024 {
                return Err(Error::Render);
            }
            for y in (0..height).step_by(limit) {
                for x in (0..width).step_by(limit) {
                    let w = (width - x).min(limit);
                    let h = (height - y).min(limit);
                    let tile = original.region_by_pixels([x, y], [w, h]);
                    let region = Rect::from_min_max(
                        pos2(x as f32 / size.x, y as f32 / size.y),
                        pos2((x + w) as f32 / size.x, (y + h) as f32 / size.y),
                    );
                    tiles.push((region, upload(std::sync::Arc::new(tile))));
                }
            }
        }
        Ok(Self {
            original,
            number: rendered.number,
            count: rendered.count,
            text: rendered.text,
            size,
            tiles,
        })
    }

    pub(super) fn paint(&self, painter: &egui::Painter, stage: Rect) -> Rect {
        let fit = (stage.width() / self.size.x).min(stage.height() / self.size.y);
        let area = Rect::from_center_size(stage.center(), self.size * fit);
        let transform = RectTransform::from_to(super::UNIT, area);
        for (region, handle) in &self.tiles {
            painter.image(
                handle.id(),
                transform.transform_rect(*region),
                super::UNIT,
                Color32::WHITE,
            );
        }
        area
    }
}

impl Renderer {
    pub(super) fn open(path: PathBuf, ctx: egui::Context) -> Result<Self, Error> {
        let (requests, input) = sync_channel(1);
        let (output, replies) = sync_channel(1);
        // Queue the initial page before the worker can fail and close its input.
        requests.try_send(1).map_err(|_| Error::Worker)?;
        std::thread::Builder::new()
            .name("pdf-pages".into())
            .spawn(move || {
                let doc = match Document::open(&path) {
                    Ok(doc) => doc,
                    Err(error) => {
                        let _ = output.send(Err(error));
                        ctx.request_repaint();
                        return;
                    }
                };
                while let Ok(number) = input.recv() {
                    let result = doc.render(number).map(|pixels| Rendered {
                        number,
                        count: doc.count,
                        text: pixels.text,
                        image: egui::ColorImage::from_rgba_premultiplied(pixels.size, &pixels.rgba),
                    });
                    if output.send(result).is_err() {
                        break;
                    }
                    ctx.request_repaint();
                }
            })
            .map_err(|_| Error::Worker)?;
        Ok(Self {
            requests,
            replies,
            pending: Some(1),
            target: 1,
        })
    }

    // Keep one job in flight. Repeated navigation only changes the final destination.
    pub(super) fn request(&mut self, number: usize) -> Result<(), Error> {
        self.target = number;
        if self.pending.is_none() {
            self.requests.try_send(number).map_err(|_| Error::Worker)?;
            self.pending = Some(number);
        }
        Ok(())
    }

    pub(super) fn poll(&mut self, ctx: &egui::Context) -> Result<Option<Page>, Error> {
        let Some(requested) = self.pending else {
            return Ok(None);
        };
        let reply = match self.replies.try_recv() {
            Ok(reply) => reply,
            Err(TryRecvError::Empty) => return Ok(None),
            Err(TryRecvError::Disconnected) => return Err(Error::Worker),
        };
        self.pending = None;
        if requested != self.target {
            self.request(self.target)?;
            return Ok(None);
        }
        Page::upload(ctx, reply?).map(Some)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rapid_navigation_discards_superseded_results_before_upload() {
        let (requests, next) = sync_channel(1);
        let (output, replies) = sync_channel(1);
        let mut renderer = Renderer {
            requests,
            replies,
            pending: None,
            target: 1,
        };
        let ctx = egui::Context::default();
        renderer.request(2).unwrap();
        renderer.request(3).unwrap();
        renderer.request(4).unwrap();
        assert_eq!(next.try_recv(), Ok(2));
        output.try_send(Err(Error::Render)).unwrap();
        assert!(renderer.poll(&ctx).unwrap().is_none());
        assert_eq!(next.try_recv(), Ok(4));
        output
            .try_send(Ok(Rendered {
                number: 4,
                count: 4,
                text: None,
                image: egui::ColorImage::filled([16, 9], Color32::WHITE),
            }))
            .unwrap();
        let page = renderer.poll(&ctx).unwrap().unwrap();
        assert_eq!(page.number, 4);
        assert_eq!(page.tiles.len(), 1);
        assert!(renderer.poll(&ctx).unwrap().is_none());
    }

    #[test]
    fn wide_page_keeps_all_pixels_on_a_small_texture_limit() {
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(
            egui::RawInput {
                max_texture_side: Some(2048),
                ..Default::default()
            },
            |ui| {
                let image = egui::ColorImage::filled([2560, 8], Color32::WHITE);
                let page = Page::upload(
                    ui.ctx(),
                    Rendered {
                        number: 1,
                        count: 1,
                        text: None,
                        image,
                    },
                )
                .unwrap();
                assert_eq!(page.size, vec2(2560., 8.));
                assert_eq!(page.tiles.len(), 2);
                let (first, second) = (&page.tiles[0], &page.tiles[1]);
                assert_eq!(first.1.size(), [2048, 8]);
                assert_eq!(second.1.size(), [512, 8]);
                assert_eq!(first.0.right(), second.0.left());
                assert_eq!(first.0.union(second.0), super::super::UNIT);
            },
        );
        output.textures_delta.clear();
    }
}
