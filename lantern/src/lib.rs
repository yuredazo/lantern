//! Shares GPU frames between apps on one Windows PC.
#![cfg(windows)]

mod receiver;
mod sender;

use std::fmt;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use windows::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows::Win32::System::Memory::{
    CreateFileMappingW, FILE_MAP_ALL_ACCESS, FILE_MAP_READ, MEMORY_MAPPED_VIEW_ADDRESS,
    MapViewOfFile, OpenFileMappingW, PAGE_READWRITE, UnmapViewOfFile,
};
use windows::core::HSTRING;

pub use receiver::{Frame, Receiver};
pub use sender::Sender;

/// The pixel format of every shared frame: 8-bit RGBA, sRGB-encoded, with premultiplied alpha.
pub const FORMAT: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT =
    windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R8G8B8A8_UNORM;

/// The longest name a sender can have, in characters.
pub const MAX_NAME: usize = 64;

/// The largest frame side, in pixels.
pub const MAX_SIDE: u32 = 16384;

const SLOTS: usize = 3;
const MAGIC: u32 = u32::from_le_bytes(*b"LNTN");
const VERSION: u32 = 1;

/// Why a sender or receiver could not do its work.
#[derive(Debug)]
pub enum Error {
    /// The name is empty, too long, or has characters other than letters, digits, spaces, `-`, `_` and `.`.
    Name,
    /// No sender with this name is running.
    NotFound,
    /// The sender's data does not follow this version of Lantern.
    Format(&'static str),
    /// A call into Windows or Direct3D failed.
    Windows(windows::core::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Name => write!(
                f,
                "a sender name has 1 to {MAX_NAME} letters, digits, spaces, '-', '_' or '.'"
            ),
            Error::NotFound => write!(f, "no sender with that name is running"),
            Error::Format(reason) => write!(f, "the sender's data is not valid: {reason}"),
            Error::Windows(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<windows::core::Error> for Error {
    fn from(error: windows::core::Error) -> Error {
        Error::Windows(error)
    }
}

#[repr(C)]
struct Header {
    magic: AtomicU32,
    version: AtomicU32,
    latest: AtomicU64,
}

fn latest(generation: u32, frame: u32) -> u64 {
    (u64::from(generation) << 32) | u64::from(frame)
}

fn generation_of(latest: u64) -> u32 {
    (latest >> 32) as u32
}

fn checked(name: &str) -> Result<&str, Error> {
    let allowed = |c: char| c.is_ascii_alphanumeric() || matches!(c, ' ' | '-' | '_' | '.');
    if name.is_empty() || name.chars().count() > MAX_NAME || !name.chars().all(allowed) {
        return Err(Error::Name);
    }
    Ok(name)
}

fn header_name(name: &str) -> HSTRING {
    HSTRING::from(format!("Local\\Lantern.{name}"))
}

fn slot_name(name: &str, generation: u32, slot: usize) -> HSTRING {
    HSTRING::from(format!("Local\\Lantern.{name}.{generation}.{slot}"))
}

fn first_generation() -> u32 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.subsec_nanos());
    nanos | 1
}

struct Mapping {
    handle: HANDLE,
    view: MEMORY_MAPPED_VIEW_ADDRESS,
}

// The view is only read and written through atomics.
unsafe impl Send for Mapping {}
unsafe impl Sync for Mapping {}

impl Mapping {
    fn create(name: &str) -> Result<Mapping, Error> {
        let size = size_of::<Header>() as u32;
        let handle = unsafe {
            CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                None,
                PAGE_READWRITE,
                0,
                size,
                &header_name(name),
            )
        }?;
        Mapping::map(handle, FILE_MAP_ALL_ACCESS.0)
    }

    fn open(name: &str) -> Result<Mapping, Error> {
        let handle = unsafe { OpenFileMappingW(FILE_MAP_READ.0, false, &header_name(name)) }
            .map_err(|_| Error::NotFound)?;
        Mapping::map(handle, FILE_MAP_READ.0)
    }

    fn map(handle: HANDLE, access: u32) -> Result<Mapping, Error> {
        let view = unsafe {
            MapViewOfFile(
                handle,
                windows::Win32::System::Memory::FILE_MAP(access),
                0,
                0,
                size_of::<Header>(),
            )
        };
        if view.Value.is_null() {
            let error = windows::core::Error::from_thread();
            unsafe {
                let _ = CloseHandle(handle);
            }
            return Err(error.into());
        }
        Ok(Mapping { handle, view })
    }

    fn header(&self) -> &Header {
        unsafe { &*self.view.Value.cast::<Header>() }
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        unsafe {
            let _ = UnmapViewOfFile(self.view);
            let _ = CloseHandle(self.handle);
        }
    }
}

fn read_latest(header: &Header) -> Result<u64, Error> {
    match header.magic.load(Ordering::Acquire) {
        MAGIC => {}
        0 => return Err(Error::NotFound),
        _ => return Err(Error::Format("not a Lantern sender")),
    }
    if header.version.load(Ordering::Acquire) != VERSION {
        return Err(Error::Format("made by another version of Lantern"));
    }
    Ok(header.latest.load(Ordering::Acquire))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_checked() {
        assert!(checked("Amayadori").is_ok());
        assert!(checked("Studio cam_2.v-1").is_ok());
        assert!(checked("").is_err());
        assert!(checked("a\\b").is_err());
        assert!(checked("Global\\x").is_err());
        assert!(checked(&"a".repeat(MAX_NAME + 1)).is_err());
        assert!(checked(&"a".repeat(MAX_NAME)).is_ok());
    }

    #[test]
    fn latest_keeps_generation_and_frame() {
        let packed = latest(0xDEAD_BEEF, 7);
        assert_eq!(generation_of(packed), 0xDEAD_BEEF);
        assert_eq!(packed as u32, 7);
    }
}
