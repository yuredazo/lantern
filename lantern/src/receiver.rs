use std::sync::atomic::Ordering;

use windows::Win32::Foundation::{E_ACCESSDENIED, GENERIC_ALL, WAIT_OBJECT_0};
use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_TEXTURE2D_DESC, ID3D11Device, ID3D11Device5, ID3D11DeviceContext4, ID3D11Fence,
    ID3D11Texture2D,
};
use windows::Win32::Graphics::Direct3D12::{D3D12CreateDevice, ID3D12Device};
use windows::Win32::Graphics::Dxgi::{DXGI_SHARED_RESOURCE_READ, IDXGIAdapter, IDXGIDevice};
use windows::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};
use windows::core::Interface;

use crate::{
    Error, FORMAT, Header, MAX_SIDE, Mapping, Owned, SLOTS, adapter_id, checked, fence_name,
    generation_of, header_name, read_latest, slot_name,
};

/// Reads the frames of one sender into a Direct3D 11 device.
pub struct Receiver {
    name: String,
    mapping: Mapping,
    device: ID3D11Device5,
    context: ID3D11DeviceContext4,
    adapter: IDXGIAdapter,
    watched: Option<(u32, Option<Owned>)>,
    session: u32,
    fence: Option<ID3D11Fence>,
    generation: u32,
    slots: Vec<ID3D11Texture2D>,
    size: (u32, u32),
    seen: u64,
    first: u64,
    late: u64,
}

/// The newest frame: copy from `texture` on the device's immediate context before the next call.
pub struct Frame<'a> {
    pub texture: &'a ID3D11Texture2D,
    pub width: u32,
    pub height: u32,
}

impl Receiver {
    /// Finds the sender with this name.
    pub fn open(name: &str, device: &ID3D11Device) -> Result<Receiver, Error> {
        let name = checked(name)?;
        let mapping = Mapping::open(&header_name(name), size_of::<Header>())?;
        read_latest(mapping.header())?;
        let adapter = unsafe { device.cast::<IDXGIDevice>()?.GetAdapter() }?;
        let context = unsafe { device.GetImmediateContext() }?.cast()?;
        let mut receiver = Receiver {
            name: name.to_string(),
            mapping,
            device: device.cast()?,
            context,
            adapter,
            watched: None,
            session: 0,
            fence: None,
            generation: 0,
            slots: Vec::new(),
            size: (0, 0),
            seen: 0,
            first: 0,
            late: 0,
        };
        receiver.follow()?;
        Ok(receiver)
    }

    /// The newest frame published since the last call that the sender's GPU has finished, if there is one.
    pub fn frame(&mut self) -> Result<Option<Frame<'_>>, Error> {
        let latest = self.follow()?;
        if latest == 0 || latest == self.seen {
            return Ok(None);
        }
        let generation = generation_of(latest);
        if generation != self.generation {
            self.slots.clear();
            self.open_slots(generation)?;
            self.generation = generation;
            self.first = latest;
        }
        let Some(fence) = &self.fence else {
            return Ok(None);
        };
        let completed = unsafe { fence.GetCompletedValue() };
        let fences = &self.mapping.header().slot_fences;
        let value = fences[slot_of(latest)].load(Ordering::Acquire);
        let (shown, value) = if completed >= value {
            (latest, value)
        } else {
            // Without this a receiver polling in step with the sender can miss every frame: the newest is
            // always still on the GPU. The one before it stays in its slot for two more frames.
            let previous = latest - 1;
            let before = fences[slot_of(previous)].load(Ordering::Acquire);
            if previous < self.first
                || previous <= self.seen
                || before + 1 != value
                || completed < before
            {
                self.late += 1;
                return Ok(None);
            }
            (previous, before)
        };
        unsafe { self.context.Wait(fence, value) }?;
        self.seen = shown;
        Ok(Some(Frame {
            texture: &self.slots[slot_of(shown)],
            width: self.size.0,
            height: self.size.1,
        }))
    }

    /// How many calls to `frame` found a newer frame than the last one returned but none the GPU had finished.
    pub fn late(&self) -> u64 {
        self.late
    }

    fn follow(&mut self) -> Result<u64, Error> {
        let header = self.mapping.header();
        let latest = read_latest(header)?;
        let process = header.process.load(Ordering::Acquire);
        if self
            .watched
            .as_ref()
            .is_none_or(|(watched, _)| *watched != process)
        {
            let handle = match unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, process) } {
                Ok(handle) => Some(Owned(handle)),
                Err(error) if error.code() == E_ACCESSDENIED => None,
                Err(_) => return Err(Error::NotFound),
            };
            self.watched = Some((process, handle));
        }
        if let Some((_, Some(handle))) = &self.watched
            && unsafe { WaitForSingleObject(handle.0, 0) } == WAIT_OBJECT_0
        {
            return Err(Error::NotFound);
        }
        let session = header.session.load(Ordering::Acquire);
        if session != self.session {
            let ours = adapter_id(unsafe { self.adapter.GetDesc() }?.AdapterLuid);
            if header.adapter() != ours {
                return Err(Error::OtherGpu);
            }
            self.fence = Some(self.open_fence(session)?);
            self.session = session;
            self.generation = 0;
            self.slots.clear();
            self.seen = 0;
        }
        Ok(latest)
    }

    fn open_fence(&self, session: u32) -> Result<ID3D11Fence, Error> {
        let mut opener: Option<ID3D12Device> = None;
        unsafe { D3D12CreateDevice(&self.adapter, D3D_FEATURE_LEVEL_11_0, &mut opener) }?;
        let opener = opener.ok_or(Error::Format("Direct3D 12 is not available"))?;
        let handle = Owned(unsafe {
            opener.OpenSharedHandleByName(&fence_name(&self.name, session), GENERIC_ALL.0)
        }?);
        let mut fence: Option<ID3D11Fence> = None;
        unsafe { self.device.OpenSharedFence(handle.0, &mut fence) }?;
        fence.ok_or(Error::Format("the sender's fence did not open"))
    }

    fn open_slots(&mut self, generation: u32) -> Result<(), Error> {
        let mut size = None;
        for slot in 0..SLOTS {
            let texture: ID3D11Texture2D = unsafe {
                self.device.OpenSharedResourceByName(
                    &slot_name(&self.name, generation, slot),
                    DXGI_SHARED_RESOURCE_READ.0,
                )
            }?;
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            unsafe { texture.GetDesc(&mut desc) };
            if desc.Format != FORMAT
                || desc.MipLevels != 1
                || desc.ArraySize != 1
                || desc.SampleDesc.Count != 1
                || !(1..=MAX_SIDE).contains(&desc.Width)
                || !(1..=MAX_SIDE).contains(&desc.Height)
                || size.is_some_and(|size| size != (desc.Width, desc.Height))
            {
                return Err(Error::Format("a shared texture has the wrong shape"));
            }
            size = Some((desc.Width, desc.Height));
            self.slots.push(texture);
        }
        self.size = size.unwrap_or_default();
        Ok(())
    }
}

fn slot_of(latest: u64) -> usize {
    latest as u32 as usize % SLOTS
}
