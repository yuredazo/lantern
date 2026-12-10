//! Shares GPU frames between apps on one Windows PC.
#![cfg(windows)]

mod directory;
mod receiver;
mod sender;

use std::fmt;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use windows::Win32::Foundation::{
    CloseHandle, E_ACCESSDENIED, HANDLE, INVALID_HANDLE_VALUE, LUID, WAIT_OBJECT_0,
};
use windows::Win32::System::Memory::{
    CreateFileMappingW, FILE_MAP, FILE_MAP_ALL_ACCESS, FILE_MAP_READ, MEMORY_MAPPED_VIEW_ADDRESS,
    MapViewOfFile, OpenFileMappingW, PAGE_READWRITE, UnmapViewOfFile,
};
use windows::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};
use windows::core::HSTRING;

pub use directory::senders;
pub use receiver::{Frame, Receiver};
pub use sender::Sender;

/// The pixel format of every shared frame: 8-bit RGBA, sRGB-encoded, with premultiplied alpha.
pub const FORMAT: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT =
    windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_R8G8B8A8_UNORM;

/// The longest name a sender can have, in characters.
pub const MAX_NAME: usize = 64;

/// The largest frame side, in pixels.
pub const MAX_SIDE: u32 = 16384;

/// How many senders can run at once.
pub const MAX_SENDERS: usize = 64;

const SLOTS: usize = 3;
const MAGIC: u32 = u32::from_le_bytes(*b"LNTN");
const VERSION: u32 = 2;

/// Why a sender or receiver could not do its work.
#[derive(Debug)]
pub enum Error {
    /// The name is empty, too long, or has characters other than letters, digits, spaces, `-`, `_` and `.`.
    Name,
    /// No sender with this name is running.
    NotFound,
    /// A running sender already uses this name.
    Taken,
    /// `MAX_SENDERS` senders are already running.
    Full,
    /// The sender draws on another graphics card than the receiver.
    OtherGpu,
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
            Error::Taken => write!(f, "another running app already sends under that name"),
            Error::Full => write!(f, "{MAX_SENDERS} senders are already running"),
            Error::OtherGpu => write!(f, "the sender draws on a different graphics card"),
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
    process: AtomicU32,
    session: AtomicU32,
    adapter_low: AtomicU32,
    adapter_high: AtomicU32,
    slot_fences: [AtomicU64; SLOTS],
}

impl Header {
    fn adapter(&self) -> (u32, u32) {
        (
            self.adapter_low.load(Ordering::Acquire),
            self.adapter_high.load(Ordering::Acquire),
        )
    }

    fn live(&self) -> bool {
        self.magic.load(Ordering::Acquire) == MAGIC && alive(self.process.load(Ordering::Acquire))
    }
}

fn adapter_id(luid: LUID) -> (u32, u32) {
    (luid.LowPart, luid.HighPart as u32)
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

fn fence_name(name: &str, session: u32) -> HSTRING {
    HSTRING::from(format!("Local\\Lantern.{name}.{session}.fence"))
}

fn random_start() -> u32 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.subsec_nanos());
    nanos | 1
}

fn alive(process: u32) -> bool {
    if process == 0 {
        return false;
    }
    match unsafe { OpenProcess(PROCESS_SYNCHRONIZE, false, process) } {
        Ok(handle) => {
            let handle = Owned(handle);
            let waited = unsafe { WaitForSingleObject(handle.0, 0) };
            waited != WAIT_OBJECT_0
        }
        Err(error) => error.code() == E_ACCESSDENIED,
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

struct Mapping {
    _handle: Owned,
    view: MEMORY_MAPPED_VIEW_ADDRESS,
}

// The views are only changed through atomics or under the sender list's lock.
unsafe impl Send for Mapping {}
unsafe impl Sync for Mapping {}

impl Mapping {
    fn create(name: &HSTRING, size: usize) -> Result<Mapping, Error> {
        let handle = unsafe {
            CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                None,
                PAGE_READWRITE,
                0,
                size as u32,
                name,
            )
        }?;
        Mapping::map(Owned(handle), FILE_MAP_ALL_ACCESS, size)
    }

    fn open(name: &HSTRING, size: usize) -> Result<Mapping, Error> {
        let handle = unsafe { OpenFileMappingW(FILE_MAP_READ.0, false, name) }
            .map_err(|_| Error::NotFound)?;
        Mapping::map(Owned(handle), FILE_MAP_READ, size)
    }

    fn map(handle: Owned, access: FILE_MAP, size: usize) -> Result<Mapping, Error> {
        let view = unsafe { MapViewOfFile(handle.0, access, 0, 0, size) };
        if view.Value.is_null() {
            return Err(windows::core::Error::from_thread().into());
        }
        Ok(Mapping {
            _handle: handle,
            view,
        })
    }

    fn header(&self) -> &Header {
        unsafe { &*self.view.Value.cast::<Header>() }
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        unsafe {
            let _ = UnmapViewOfFile(self.view);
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

    #[test]
    fn a_process_that_exited_is_not_alive() {
        let mut child = std::process::Command::new("cmd")
            .args(["/C", "exit"])
            .spawn()
            .unwrap();
        let process = child.id();
        child.wait().unwrap();
        assert!(!alive(process));
        assert!(alive(std::process::id()));
        assert!(!alive(0));
    }
}
