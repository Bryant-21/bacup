use crate::error::{RenderError, Result};

#[derive(Clone)]
pub struct Gpu {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
}

impl Gpu {
    pub fn headless() -> Result<Gpu> {
        let instance = wgpu::Instance::default();
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .map_err(|_| RenderError::NoAdapter)?;
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
            .map_err(|err| RenderError::Device(err.to_string()))?;
        Ok(Gpu { device, queue })
    }

    pub fn from_app(device: &wgpu::Device, queue: &wgpu::Queue) -> Gpu {
        Gpu { device: device.clone(), queue: queue.clone() }
    }
}
