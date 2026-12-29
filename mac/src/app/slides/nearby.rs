//! Explicit sharing controls are separate from PDF rendering and editing.
use super::{Locale, Page, Presenter, Rehearsal, Session, SlideSnapshot, egui, text};
use crate::runtime::{AppSnapshot, MediaPhase, RuntimeOwner};

pub(super) struct Broadcast {
    pages: tokio::sync::watch::Sender<SlideSnapshot>,
    revision: u64,
}

impl SlideSnapshot {
    fn capture(page: &Page, session: &Session) -> Self {
        Self {
            number: page.number as u32,
            count: page.count as u32,
            image: page.original.clone(),
            marks: session.visible().cloned().collect(),
        }
    }
}

impl Rehearsal {
    pub(super) fn publish(&mut self, page: &Page) {
        let Some(broadcast) = &mut self.broadcast else {
            return;
        };
        if broadcast.revision == self.session.revision {
            return;
        }
        broadcast
            .pages
            .send_replace(SlideSnapshot::capture(page, &self.session));
        broadcast.revision = self.session.revision;
    }
}

impl Presenter {
    pub(in crate::app) fn nearby(
        &mut self,
        ui: &mut egui::Ui,
        locale: Locale,
        state: &AppSnapshot,
        runtime: &RuntimeOwner,
        command_error: &mut bool,
    ) {
        let label = |zh, en| text(locale, zh, en);
        let active = self.deck.as_mut().and_then(|deck| {
            Some((
                deck.rehearsal.as_mut()?,
                deck.page.as_ref()?,
                deck.renderer.target,
            ))
        });
        if state.presenting && state.media.phase() == MediaPhase::Failed {
            ui.horizontal_wrapped(|ui| {
                ui.label(label("演示共享已中断。", "Slide sharing was interrupted."));
                if ui.button(label("关闭提示", "Dismiss")).clicked() {
                    *command_error = !runtime.stop_sharing(state.media.generation());
                }
            });
            return;
        }
        let Some((show, page, target)) = active else {
            return;
        };
        if show.broadcast.as_ref().is_some_and(|b| b.pages.is_closed()) {
            show.broadcast = None;
        }
        ui.horizontal_wrapped(|ui| {
            if show.broadcast.is_some() || state.presenting {
                let live = state.presenting && state.media.phase() == MediaPhase::Sharing;
                ui.strong(if live {
                    label("正在共享演示", "Sharing slides")
                } else {
                    label("正在切换共享状态…", "Updating sharing…")
                });
                if ui.button(label("停止共享", "Stop sharing")).clicked() {
                    show.broadcast = None;
                    if state.presenting {
                        *command_error = !runtime.stop_sharing(state.media.generation());
                    }
                }
            } else {
                let ready = state.access().publish();
                if ui
                    .add_enabled(
                        ready && target == page.number,
                        egui::Button::new(label("共享到附近设备", "Share nearby")),
                    )
                    .clicked()
                {
                    let (pages, receiver) =
                        tokio::sync::watch::channel(SlideSnapshot::capture(page, &show.session));
                    *command_error = !runtime.start_slides(receiver);
                    if !*command_error {
                        show.broadcast = Some(Broadcast {
                            pages,
                            revision: show.session.revision,
                        });
                    }
                }
                ui.weak(if ready {
                    label(
                        "观众可切换当前页原图和标注图。",
                        "Viewers can switch between the page and its annotations.",
                    )
                } else {
                    label(
                        "请先开启附近设备并结束其他共享或观看。",
                        "Enable Nearby and stop any other sharing or viewing.",
                    )
                });
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::slides::session::{Bounds, Mark};
    use crate::publication::{AudioStatus, Event, Owner};
    use crate::remote::{Directory, ScreenAvailability};
    use crate::slide_reader::Reader;
    use std::sync::Arc;
    use std::time::Duration;

    fn sample(number: u32) -> SlideSnapshot {
        SlideSnapshot {
            number,
            count: 4,
            image: Arc::new(egui::ColorImage::filled([128, 72], egui::Color32::WHITE)),
            marks: vec![
                Mark::Circle(Bounds::new([0.1, 0.2, 0.4, 0.8]).unwrap()),
                Mark::Highlight(vec![Bounds::new([0.6, 0.3, 0.9, 0.7]).unwrap()]),
            ],
        }
    }

    #[tokio::test]
    async fn slides_announce_only_after_first_page_and_withdraw_on_close() {
        tokio::time::timeout(Duration::from_secs(5), async {
            let origin = moq_tokio::origin::spawn();
            let mut directory = Directory::start(origin.clone(), "viewer".into());
            let mut owner = Owner::default();
            let (pages, input) = tokio::sync::watch::channel(sample(2));
            owner.start_slides(7, origin.clone(), "presenter".into(), input);
            assert!(matches!(
                owner.recv().await,
                Event::Announced {
                    generation: 7,
                    audio: AudioStatus::Off,
                    ..
                }
            ));
            let first = directory.recv().await.unwrap();
            assert_eq!(first.path, "moqcast.screen/presenter");
            assert_eq!(first.view.availability, ScreenAvailability::Available);
            let sink = directory.broadcast(&first.path).unwrap();
            let mut viewer = Reader::open(&sink).await.unwrap();
            let one = viewer.next().await.unwrap().unwrap();
            assert_eq!((one.number, one.revision), (2, 1));
            assert!(one.original.iter().all(|&c| c == 255));
            let overlay = one.annotated.as_ref().unwrap();
            assert!(overlay.as_chunks::<3>().0.contains(&[235, 77, 40]));
            assert!(overlay.as_chunks::<3>().0.contains(&[255, 240, 165]));
            pages.send_replace(sample(3));
            let mut final_page = sample(4);
            final_page.marks.clear();
            pages.send_replace(final_page);
            let next = tokio::select! {
                _=owner.recv()=>panic!("unexpected end"),
                page=viewer.next()=>page.unwrap().unwrap(),
            };
            assert_eq!((next.number, next.revision), (4, 2));
            assert_eq!(one.session, next.session);
            assert!(next.annotated.is_none());
            drop(pages);
            assert!(matches!(
                owner.recv().await,
                Event::Ended {
                    generation: 7,
                    result: Ok(())
                }
            ));
            assert_eq!(
                directory.recv().await.unwrap().view.availability,
                ScreenAvailability::Withdrawn
            );
            let (discard, input) = tokio::sync::watch::channel(sample(1));
            owner.start_slides(8, origin, "presenter".into(), input);
            drop(discard);
            assert!(matches!(
                owner.recv().await,
                Event::Ended {
                    generation: 8,
                    result: Ok(())
                }
            ));
            directory.stop().await.unwrap();
        })
        .await
        .unwrap();
    }
}
