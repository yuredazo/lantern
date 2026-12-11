use std::sync::atomic::Ordering;

use windows::Win32::Foundation::GENERIC_ALL;
use windows::Win32::Graphics::Direct3D12::{
    D3D12_FENCE_FLAG_SHARED, D3D12_HEAP_FLAG_SHARED, D3D12_HEAP_PROPERTIES,
    D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_DESC, D3D12_RESOURCE_DIMENSION_TEXTURE2D,
    D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET, D3D12_RESOURCE_FLAG_ALLOW_SIMULTANEOUS_ACCESS,
    D3D12_RESOURCE_STATE_COMMON, D3D12_TEXTURE_LAYOUT_UNKNOWN, ID3D12CommandQueue, ID3D12Device,
    ID3D12Fence, ID3D12Resource,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;

use crate::directory::Listing;
use crate::{
    Error, FORMAT, Header, MAGIC, MAX_SIDE, Mapping, Owned, SLOTS, VERSION, adapter_id, checked,
    fence_name, header_name, latest, random_start, slot_name,
};

/// Publishes frames under a name for receivers in other processes.
pub struct Sender {
    name: String,
    mapping: Mapping,
    listing: Listing,
    device: ID3D12Device,
    queue: ID3D12CommandQueue,
    fence: ID3D12Fence,
    _fence_handle: Owned,
    fenced: u64,
    slot_fenced: [u64; SLOTS],
    generation: u32,
    size: (u32, u32),
    slots: Vec<(ID3D12Resource, Owned)>,
    frame: u32,
}

impl Sender {
    /// Starts a sender on the device and queue that will write its frames.
    pub fn new(
        name: &str,
        device: &ID3D12Device,
        queue: &ID3D12CommandQueue,
    ) -> Result<Sender, Error> {
        let name = checked(name)?;
        let listing = Listing::open()?;
        let mut locked = listing.lock()?;
        let mapping = Mapping::create(&header_name(name), size_of::<Header>())?;
        let header = mapping.header();
        if header.live() {
            return Err(Error::Taken);
        }
        let session = random_start();
        let fence: ID3D12Fence = unsafe { device.CreateFence(0, D3D12_FENCE_FLAG_SHARED) }?;
        let fence_handle = Owned(unsafe {
            device.CreateSharedHandle(&fence, None, GENERIC_ALL.0, &fence_name(name, session))
        }?);
        locked.add(name)?;
        let (adapter_low, adapter_high) = adapter_id(unsafe { device.GetAdapterLuid() });
        header.magic.store(0, Ordering::Release);
        header.latest.store(0, Ordering::Release);
        for slot_fence in &header.slot_fences {
            slot_fence.store(0, Ordering::Release);
        }
        header.process.store(std::process::id(), Ordering::Release);
        header.session.store(session, Ordering::Release);
        header.adapter_low.store(adapter_low, Ordering::Release);
        header.adapter_high.store(adapter_high, Ordering::Release);
        header.version.store(VERSION, Ordering::Release);
        header.magic.store(MAGIC, Ordering::Release);
        drop(locked);
        Ok(Sender {
            name: name.to_string(),
            mapping,
            listing,
            device: device.clone(),
            queue: queue.clone(),
            fence,
            _fence_handle: fence_handle,
            fenced: 0,
            slot_fenced: [0; SLOTS],
            generation: random_start(),
            size: (0, 0),
            slots: Vec::new(),
            frame: 0,
        })
    }

    /// Makes the slot textures for this frame size; true means they were replaced and must be wrapped again.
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

    /// The slot to write the next frame into, or None while that slot's last frame is still on the GPU.
    pub fn next_slot(&self) -> Option<usize> {
        let slot = self.frame.wrapping_add(1) as usize % SLOTS;
        if self.slots.is_empty()
            || unsafe { self.fence.GetCompletedValue() } < self.slot_fenced[slot]
        {
            return None;
        }
        Some(slot)
    }

    /// Publishes the slot from `next_slot`; call it after submitting the work that writes it.
    pub fn sent(&mut self) -> Result<(), Error> {
        let fenced = self.fenced + 1;
        unsafe { self.queue.Signal(&self.fence, fenced) }?;
        self.fenced = fenced;
        self.frame = self.frame.wrapping_add(1);
        let slot = self.frame as usize % SLOTS;
        self.slot_fenced[slot] = fenced;
        let header = self.mapping.header();
        header.slot_fences[slot].store(fenced, Ordering::Release);
        header
            .latest
            .store(latest(self.generation, self.frame), Ordering::Release);
        Ok(())
    }
}

impl Drop for Sender {
    fn drop(&mut self) {
        let locked = self.listing.lock();
        self.mapping.header().magic.store(0, Ordering::Release);
        if let Ok(mut locked) = locked {
            locked.remove(&self.name);
        }
    }
}
