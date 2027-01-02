//! Growable GPU storage buffers and offscreen render targets.

use bytemuck::Pod;

pub(super) struct Targets {
    pub(super) size: (u32, u32),
    pub(super) tex: (u32, u32),
    pub(super) scene: wgpu::Texture,
    pub(super) scene_view: wgpu::TextureView,
    pub(super) present_group: wgpu::BindGroup,
    /// The inside of large blurred glass, at half resolution. Glass of one
    /// pass never overlaps, and each pass draws its own before it is read, so
    /// every pass shares it.
    pub(super) half_view: wgpu::TextureView,
    /// `half_view` bound as an image of the shape pipeline.
    pub(super) half_group: wgpu::BindGroup,
    /// The backdrop of each pass with glass, by pass.
    pub(super) levels: Vec<Option<Level>>,
}

/// What the glass of one pass reads: the scene up to that pass, blurred into
/// a mip chain.
pub(super) struct Level {
    pub(super) backdrop: wgpu::Texture,
    pub(super) mip_views: Vec<wgpu::TextureView>,
    pub(super) mip_groups: Vec<wgpu::BindGroup>,
    pub(super) glass_group: wgpu::BindGroup,
    pub(super) stats_group: wgpu::BindGroup,
}

pub(super) struct Growable {
    pub(super) buffer: wgpu::Buffer,
    label: &'static str,
}

impl Growable {
    pub(super) fn new(device: &wgpu::Device, label: &'static str, size: u64) -> Self {
        Self { buffer: Self::make(device, label, size), label }
    }
    fn make(device: &wgpu::Device, label: &str, size: u64) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    }
    /// Returns true when the buffer was reallocated.
    pub(super) fn write<T: Pod>(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, data: &[T]) -> bool {
        if data.is_empty() {
            return false;
        }
        let bytes: &[u8] = bytemuck::cast_slice(data);
        let grown = bytes.len() as u64 > self.buffer.size();
        if grown {
            self.buffer = Self::make(device, self.label, (bytes.len() as u64).next_power_of_two());
        }
        queue.write_buffer(&self.buffer, 0, bytes);
        grown
    }
}
