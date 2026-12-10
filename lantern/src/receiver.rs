use windows::Win32::Graphics::Direct3D11::{
    D3D11_TEXTURE2D_DESC, ID3D11Device, ID3D11Device1, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::DXGI_SHARED_RESOURCE_READ;
use windows::core::Interface;

use crate::{
    Error, FORMAT, MAX_SIDE, Mapping, SLOTS, checked, generation_of, read_latest, slot_name,
};

/// Reads the frames of one sender into a Direct3D 11 device.
pub struct Receiver {
    name: String,
    mapping: Mapping,
    device: ID3D11Device1,
    generation: u32,
    slots: Vec<ID3D11Texture2D>,
    size: (u32, u32),
    seen: u64,
}

/// The newest frame: a texture of `FORMAT` to copy from before the next call.
pub struct Frame<'a> {
    /// The sender's texture holding the frame.
    pub texture: &'a ID3D11Texture2D,
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
}

impl Receiver {
    /// Finds the sender with this name.
    pub fn open(name: &str, device: &ID3D11Device) -> Result<Receiver, Error> {
        let name = checked(name)?;
        let mapping = Mapping::open(name)?;
        read_latest(mapping.header())?;
        Ok(Receiver {
            name: name.to_string(),
            mapping,
            device: device.cast()?,
            generation: 0,
            slots: Vec::new(),
            size: (0, 0),
            seen: 0,
        })
    }

    /// The frame published since the last call, if there is one.
    pub fn frame(&mut self) -> Result<Option<Frame<'_>>, Error> {
        let latest = read_latest(self.mapping.header())?;
        if latest == 0 || latest == self.seen {
            return Ok(None);
        }
        let generation = generation_of(latest);
        if generation != self.generation {
            self.slots.clear();
            self.open_slots(generation)?;
            self.generation = generation;
        }
        self.seen = latest;
        let slot = latest as u32 as usize % SLOTS;
        Ok(Some(Frame {
            texture: &self.slots[slot],
            width: self.size.0,
            height: self.size.1,
        }))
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
