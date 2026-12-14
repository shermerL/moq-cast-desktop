//! Read the output of the same Metal renderer used by the macOS player.
use anyhow::{Result, ensure};
use eframe::egui_wgpu::wgpu;
use moq_video::render;

pub(super) struct Readback {
    device: wgpu::Device,
    queue: wgpu::Queue,
    renderer: render::Renderer,
}

impl Readback {
    pub(super) fn new() -> Result<Self> {
        let (device, queue) = tokio::runtime::Handle::current().block_on(async {
            let adapter = wgpu::Instance::default()
                .request_adapter(&Default::default())
                .await?;
            Ok::<_, anyhow::Error>(adapter.request_device(&Default::default()).await?)
        })?;
        let mut config = render::Config::new();
        config.usage = wgpu::TextureUsages::COPY_SRC;
        let renderer = render::Renderer::new(&device, &queue, config)?;
        Ok(Self {
            device,
            queue,
            renderer,
        })
    }

    pub(super) fn verify(&mut self, frame: &moq_video::Frame, index: usize) -> Result<()> {
        let texture = self.renderer.render(frame)?;
        let extent = texture.size();
        ensure!(
            extent.width == 1920 && extent.height == 1080,
            "unexpected presented dimensions"
        );
        let row = (extent.width * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("codec probe readback"),
            size: u64::from(row) * u64::from(extent.height),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut command = self.device.create_command_encoder(&Default::default());
        command.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: Some(extent.height),
                },
            },
            extent,
        );
        self.queue.submit([command.finish()]);
        let (tx, rx) = std::sync::mpsc::channel();
        buffer.map_async(wgpu::MapMode::Read, .., move |result| {
            let _ = tx.send(result);
        });
        self.device.poll(wgpu::PollType::wait_indefinitely())?;
        rx.recv()??;
        let pixels = buffer.slice(..).get_mapped_range()?;
        super::verify_pixels(&pixels, row as usize, index)
    }
}
