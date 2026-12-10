use std::marker::PhantomData;

use windows::Win32::Foundation::{WAIT_ABANDONED, WAIT_OBJECT_0};
use windows::Win32::System::Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject};
use windows::core::HSTRING;

use crate::{Error, MAX_NAME, MAX_SENDERS, Mapping, Owned, checked, header_name};

const LIST: &str = "Local\\Lantern.Senders";
const LOCK: &str = "Local\\Lantern.Senders.Lock";
const LOCK_WAIT_MS: u32 = 2000;

#[repr(C)]
struct Names {
    entries: [[u8; MAX_NAME + 1]; MAX_SENDERS],
}

pub(crate) struct Listing {
    lock: Owned,
    mapping: Mapping,
}

impl Listing {
    pub(crate) fn open() -> Result<Listing, Error> {
        let lock = Owned(unsafe { CreateMutexW(None, false, &HSTRING::from(LOCK)) }?);
        let mapping = Mapping::create(&HSTRING::from(LIST), size_of::<Names>())?;
        Ok(Listing { lock, mapping })
    }

    pub(crate) fn lock(&self) -> Result<Locked<'_>, Error> {
        let waited = unsafe { WaitForSingleObject(self.lock.0, LOCK_WAIT_MS) };
        if waited != WAIT_OBJECT_0 && waited != WAIT_ABANDONED {
            return Err(Error::Format("the sender list stayed locked"));
        }
        Ok(Locked {
            listing: self,
            _same_thread: PhantomData,
        })
    }
}

pub(crate) struct Locked<'a> {
    listing: &'a Listing,
    _same_thread: PhantomData<*const ()>,
}

impl Locked<'_> {
    fn names(&mut self) -> &mut Names {
        unsafe { &mut *self.listing.mapping.view.Value.cast::<Names>() }
    }

    pub(crate) fn add(&mut self, name: &str) -> Result<(), Error> {
        let names = self.names();
        for entry in &mut names.entries {
            if name_in(entry).is_none_or(|listed| listed != name && !live(listed)) {
                entry[0] = 0;
            }
        }
        if names
            .entries
            .iter()
            .any(|entry| name_in(entry) == Some(name))
        {
            return Ok(());
        }
        let free = names
            .entries
            .iter_mut()
            .find(|entry| entry[0] == 0)
            .ok_or(Error::Full)?;
        free[0] = name.len() as u8;
        free[1..=name.len()].copy_from_slice(name.as_bytes());
        Ok(())
    }

    pub(crate) fn remove(&mut self, name: &str) {
        for entry in &mut self.names().entries {
            if name_in(entry) == Some(name) {
                entry[0] = 0;
            }
        }
    }

    fn listed(&mut self) -> Vec<String> {
        self.names()
            .entries
            .iter()
            .filter_map(|entry| name_in(entry).map(str::to_string))
            .collect()
    }
}

impl Drop for Locked<'_> {
    fn drop(&mut self) {
        unsafe {
            let _ = ReleaseMutex(self.listing.lock.0);
        }
    }
}

fn name_in(entry: &[u8; MAX_NAME + 1]) -> Option<&str> {
    let length = usize::from(entry[0]);
    if length == 0 || length > MAX_NAME {
        return None;
    }
    std::str::from_utf8(&entry[1..=length])
        .ok()
        .and_then(|name| checked(name).ok())
}

fn live(name: &str) -> bool {
    Mapping::open(&header_name(name), size_of::<crate::Header>())
        .is_ok_and(|mapping| mapping.header().live())
}

/// The names of the senders running now, sorted.
pub fn senders() -> Result<Vec<String>, Error> {
    let listing = Listing::open()?;
    let listed = listing.lock()?.listed();
    let mut running: Vec<String> = listed.into_iter().filter(|name| live(name)).collect();
    running.sort_unstable();
    running.dedup();
    Ok(running)
}
