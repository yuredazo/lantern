use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::JoinHandle;

use windows::Win32::Foundation::{CloseHandle, GENERIC_ALL, HANDLE};
use windows::Win32::Graphics::Direct3D12::{
    D3D12_FENCE_FLAG_NONE, D3D12_HEAP_FLAG_SHARED, D3D12_HEAP_PROPERTIES, D3D12_HEAP_TYPE_DEFAULT,
    D3D12_RESOURCE_DESC, D3D12_RESOURCE_DIMENSION_TEXTURE2D,
    D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET, D3D12_RESOURCE_FLAG_ALLOW_SIMULTANEOUS_ACCESS,
    D3D12_RESOURCE_STATE_COMMON, D3D12_TEXTURE_LAYOUT_UNKNOWN, ID3D12CommandQueue, ID3D12Device,
    ID3D12Fence, ID3D12Resource,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::Win32::System::Threading::{CreateEventW, INFINITE, SetEvent, WaitForSingleObject};

use crate::{
    Error, FORMAT, MAGIC, MAX_SIDE, Mapping, SLOTS, VERSION, checked, first_generation, latest,
    slot_name,
};

/// Publishes frames under a name for receivers in other processes.
pub struct Sender {
    name: String,
    mapping: Arc<Mapping>,
    device: ID3D12Device,
    queue: ID3D12CommandQueue,
    fence: ID3D12Fence,
    fenced: u64,
    event: Arc<Owned>,
    pending: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
    waiter: Option<JoinHandle<()>>,
    generation: u32,
    size: (u32, u32),
    slots: Vec<(ID3D12Resource, Owned)>,
    frame: u32,
    submitted: u64,
}

impl Sender {
    /// Starts a sender on the device and queue that will write its frames.
    pub fn new(
        name: &str,
        device: &ID3D12Device,
        queue: &ID3D12CommandQueue,
    ) -> Result<Sender, Error> {
        let name = checked(name)?;
        let mapping = Arc::new(Mapping::create(name)?);
        let header = mapping.header();
        header.latest.store(0, Ordering::Release);
        header.version.store(VERSION, Ordering::Release);
        header.magic.store(MAGIC, Ordering::Release);
        let fence: ID3D12Fence = unsafe { device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }?;
        let event = Arc::new(Owned(unsafe { CreateEventW(None, false, false, None) }?));
        let pending = Arc::new(AtomicU64::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let waiter = {
            let (mapping, event, pending, stop) = (
                mapping.clone(),
                event.clone(),
                pending.clone(),
                stop.clone(),
            );
            std::thread::Builder::new()
                .name(format!("Lantern {name}"))
                .spawn(move || {
                    while unsafe { WaitForSingleObject(event.0, INFINITE) }.0 == 0
                        && !stop.load(Ordering::Acquire)
                    {
                        let latest = pending.load(Ordering::Acquire);
                        mapping.header().latest.store(latest, Ordering::Release);
                    }
                })
                .map_err(|error| Error::Windows(windows::core::Error::from(error)))?
        };
        Ok(Sender {
            name: name.to_string(),
            mapping,
            device: device.clone(),
            queue: queue.clone(),
            fence,
            fenced: 0,
            event,
            pending,
            stop,
            waiter: Some(waiter),
            generation: first_generation(),
            size: (0, 0),
            slots: Vec::new(),
            frame: 0,
            submitted: 0,
        })
    }

    /// Makes the slot textures for frames of this size, if they are not that size already.
    ///
    /// Returns true when the textures were replaced, so the caller wraps them again.
    pub fn resize(&mut self, width: u32, height: u32) -> Result<bool, Error> {
        if (width, height) == self.size && !self.slots.is_empty() {
            return Ok(false);
        }
        if !(1..=MAX_SIDE).contains(&width) || !(1..=MAX_SIDE).contains(&height) {
            return Err(Error::Format("a frame side is 1 to 16384 pixels"));
        }
        self.slots.clear();
        self.generation = self.generation.wrapping_add(1).max(1);
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Alignment: 0,
            Width: u64::from(width),
            Height: height,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: FORMAT,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
            Flags: D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET
                | D3D12_RESOURCE_FLAG_ALLOW_SIMULTANEOUS_ACCESS,
        };
        let heap = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_DEFAULT,
            ..Default::default()
        };
        for slot in 0..SLOTS {
            let mut resource: Option<ID3D12Resource> = None;
            unsafe {
                self.device.CreateCommittedResource(
                    &heap,
                    D3D12_HEAP_FLAG_SHARED,
                    &desc,
                    D3D12_RESOURCE_STATE_COMMON,
                    None,
                    &mut resource,
                )
            }?;
            let resource = resource.ok_or(Error::Format("Direct3D made no texture"))?;
            let handle = unsafe {
                self.device.CreateSharedHandle(
                    &resource,
                    None,
                    GENERIC_ALL.0,
                    &slot_name(&self.name, self.generation, slot),
                )
            }?;
            self.slots.push((resource, Owned(handle)));
        }
        self.size = (width, height);
        Ok(true)
    }

    /// The textures frames are written into, in slot order.
    pub fn textures(&self) -> impl Iterator<Item = &ID3D12Resource> {
        self.slots.iter().map(|(resource, _)| resource)
    }

    /// The slot to write the next frame into, or None while the last frame is still on the GPU.
    pub fn next_slot(&self) -> Option<usize> {
        let published = self.mapping.header().latest.load(Ordering::Acquire);
        if self.slots.is_empty() || published != self.submitted {
            return None;
        }
        Some(self.frame.wrapping_add(1) as usize % SLOTS)
    }

    /// Publishes the slot from `next_slot` once the GPU finishes the work already submitted to the queue.
    pub fn sent(&mut self) -> Result<(), Error> {
        self.frame = self.frame.wrapping_add(1);
        self.fenced += 1;
        let next = latest(self.generation, self.frame);
        self.pending.store(next, Ordering::Release);
        unsafe {
            self.queue.Signal(&self.fence, self.fenced)?;
            self.fence.SetEventOnCompletion(self.fenced, self.event.0)?;
        }
        self.submitted = next;
        Ok(())
    }
}

impl Drop for Sender {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        unsafe {
            let _ = SetEvent(self.event.0);
        }
        if let Some(waiter) = self.waiter.take() {
            let _ = waiter.join();
        }
        self.mapping.header().magic.store(0, Ordering::Release);
    }
}

struct Owned(HANDLE);

// A kernel handle can be waited on and closed from any thread.
unsafe impl Send for Owned {}
unsafe impl Sync for Owned {}

impl Drop for Owned {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}
