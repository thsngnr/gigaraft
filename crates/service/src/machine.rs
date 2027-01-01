// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
//! How much memory this computer has for running a model. Nothing of it is ever sent anywhere.

use std::ffi::c_void;
use std::sync::OnceLock;

use serde::Serialize;
use windows_sys::Win32::System::SystemInformation::{
    GetPhysicallyInstalledSystemMemory, GlobalMemoryStatusEx, MEMORYSTATUSEX,
};
use windows_sys::core::{GUID, HRESULT};

const GIB: u64 = 1 << 30;
/// Graphics inside the processor get a small fixed share. What a model needs beyond that comes
/// from the ordinary memory, at the speed of the ordinary memory.
const SMALLEST_CARD: u64 = 3 * GIB;

/// What a chat of about 8000 tokens and the calculation itself take.
const CHAT: u64 = 1_200_000_000;

#[derive(Clone, Debug, Default, Serialize)]
pub struct Machine {
    card: Option<Card>,
    /// What Windows can use, in bytes. Without what is reserved for graphics.
    memory: u64,
    /// What the maker of the computer writes on the box.
    installed: u64,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Card {
    pub name: String,
    pub memory: u64,
    /// Who made the chip, as a number that all makers have agreed on.
    #[serde(skip)]
    pub vendor: u32,
    /// What Windows calls this card until it is started again.
    #[serde(skip)]
    pub luid: u64,
    #[serde(skip)]
    pub driver: Option<String>,
}

impl Card {
    pub fn maker(&self) -> Option<&'static str> {
        match self.vendor {
            0x10de => Some("NVIDIA"),
            0x1002 | 0x1022 => Some("AMD"),
            0x8086 => Some("Intel"),
            0x4d4f_4351 | 0x5143 => Some("Qualcomm"),
            _ => None,
        }
    }
}

/// Where a model finds room. That says little about how fast it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Fit {
    Card,
    /// A part of it has to go into the ordinary memory, or all of it.
    Memory,
    No,
}

impl Machine {
    /// It does not change while the service runs, or so rarely that nobody will notice.
    pub fn this() -> &'static Self {
        static THIS: OnceLock<Machine> = OnceLock::new();
        THIS.get_or_init(|| {
            let (cards, memory) = pretended().unwrap_or_else(|| (adapters(), memory()));
            Self::new(cards, memory)
        })
    }

    /// The card that is to be shown instead of the real ones, if that is being tried out.
    pub fn pretended() -> Option<Option<Card>> {
        pretended().map(|(cards, _)| cards.into_iter().find(|card| card.memory > 0))
    }

    /// The size of the largest model that fits on a card with so much memory if `free` of it is
    /// not in use. The opposite of `fit`.
    pub fn largest(total: u64, free: u64) -> Option<u64> {
        if total < SMALLEST_CARD {
            return None;
        }
        let space = free.min(total / 100 * 90).saturating_sub(CHAT);
        Some(space / 108 * 100)
    }

    fn new(cards: Vec<Card>, memory: u64) -> Self {
        // Not all programs can spread a model over several cards, so only the largest counts.
        let card = cards.into_iter().max_by_key(|card| card.memory);
        Self {
            card: card.filter(|card| card.memory >= SMALLEST_CARD),
            memory,
            installed: installed(memory),
        }
    }

    /// An estimate for a chat of about 8000 tokens with a model of this size. Checked with the
    /// structure of popular models: what has to be remembered takes 0.7 to 2.2 GB, and the
    /// calculation itself about half a gigabyte.
    pub fn fit(&self, size: u64) -> Fit {
        let need = size + size / 100 * 8 + CHAT;
        // Windows and other programs need some of both.
        let card = self.card.as_ref().map_or(0, |card| card.memory / 100 * 90);
        if need <= card {
            Fit::Card
        } else if need <= card + self.memory / 100 * 70 {
            Fit::Memory
        } else {
            Fit::No
        }
    }
}

/// For trying out what others see: name, then both sizes in GiB.
fn pretended() -> Option<(Vec<Card>, u64)> {
    let text = std::env::var("DM_MACHINE").ok()?;
    let mut parts = text.split('|');
    let name = parts.next()?.to_owned();
    let [card, memory] = [parts.next()?, parts.next()?].map(|part| part.parse::<u64>());
    Some((vec![Card { name, memory: card.ok()? * GIB, ..Card::default() }], memory.ok()? * GIB))
}

/// Windows keeps a little of the memory for the hardware. If it is a lot, graphics have it, and
/// then it is not there for anything else.
fn installed(memory: u64) -> u64 {
    let mut kilobytes = 0;
    // SAFETY: Windows writes one number.
    let is_known = unsafe { GetPhysicallyInstalledSystemMemory(&mut kilobytes) } != 0;
    let installed = kilobytes * 1024;
    let is_close = (memory..memory + 5 * GIB).contains(&installed);
    if is_known && is_close { installed } else { memory }
}

fn memory() -> u64 {
    let mut status =
        MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    // SAFETY: the structure says how large it is.
    unsafe { GlobalMemoryStatusEx(&mut status) };
    status.ullTotalPhys
}

/// `DXGI_ADAPTER_DESC1`
#[repr(C)]
struct About {
    name: [u16; 128],
    vendor: u32,
    device: u32,
    subsystem: u32,
    revision: u32,
    video_memory: usize,
    system_memory: usize,
    shared_memory: usize,
    luid: [u32; 2],
    flags: u32,
}

/// `DXGI_ADAPTER_FLAG_SOFTWARE`
const SOFTWARE: u32 = 2;

#[link(name = "dxgi", kind = "raw-dylib")]
unsafe extern "system" {
    fn CreateDXGIFactory1(interface: *const GUID, factory: *mut *mut c_void) -> HRESULT;
}

/// Asks DXGI, the only place that knows the real size for every maker.
pub fn adapters() -> Vec<Card> {
    const FACTORY: GUID = GUID::from_u128(0x770aae78_f26f_4dba_a829_253c83d1b387);
    /// Positions in the tables of `IDXGIFactory1` and `IDXGIAdapter1`, including what they inherit.
    const ENUM_ADAPTERS: usize = 12;
    const GET_DESC: usize = 10;
    const CHECK_SUPPORT: usize = 9;
    /// `IDXGIDevice`, the only one that may be asked for. The answer is the version of the driver.
    const DEVICE: GUID = GUID::from_u128(0x54ec77fa_1377_44e6_8c32_88fd5f44c84c);
    const RELEASE: usize = 2;
    type EnumAdapters = unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT;
    type GetDesc = unsafe extern "system" fn(*mut c_void, *mut About) -> HRESULT;
    type CheckSupport = unsafe extern "system" fn(*mut c_void, *const GUID, *mut i64) -> HRESULT;
    type Release = unsafe extern "system" fn(*mut c_void) -> u32;

    /// SAFETY: `object` must be a COM object whose table has a function of type `F` there.
    unsafe fn method<F: Copy>(object: *mut c_void, at: usize) -> F {
        unsafe { (*object.cast::<*const *const c_void>()).add(at).cast::<F>().read() }
    }

    let mut found = Vec::new();
    // SAFETY: the positions and types are those of the documented interfaces, which never change,
    // and every object is released exactly once after its last use.
    unsafe {
        let mut factory = std::ptr::null_mut();
        if CreateDXGIFactory1(&FACTORY, &mut factory) < 0 || factory.is_null() {
            return found;
        }
        for number in 0.. {
            let mut adapter = std::ptr::null_mut();
            let next: EnumAdapters = method(factory, ENUM_ADAPTERS);
            if next(factory, number, &mut adapter) < 0 || adapter.is_null() {
                break;
            }
            let mut about: About = std::mem::zeroed();
            let describe: GetDesc = method(adapter, GET_DESC);
            if describe(adapter, &mut about) >= 0 && about.flags & SOFTWARE == 0 {
                let end = about.name.iter().position(|c| *c == 0);
                let name = &about.name[..end.unwrap_or(about.name.len())];
                let mut version = 0;
                let check: CheckSupport = method(adapter, CHECK_SUPPORT);
                let has_version = check(adapter, &DEVICE, &mut version) >= 0;
                found.push(Card {
                    vendor: about.vendor,
                    luid: u64::from(about.luid[1]) << 32 | u64::from(about.luid[0]),
                    driver: has_version.then(|| {
                        let part = |at: u32| version >> at & 0xffff;
                        format!("{}.{}.{}.{}", part(48), part(32), part(16), part(0))
                    }),
                    name: String::from_utf16_lossy(name).trim().to_owned(),
                    memory: about.video_memory as u64,
                });
            }
            method::<Release>(adapter, RELEASE)(adapter);
        }
        method::<Release>(factory, RELEASE)(factory);
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn estimates_like_experience() {
        // 8B, 14B, 27B, 35B and 70B with about four bits.
        let models = [5.0, 9.0, 16.6, 21.7, 42.5].map(|size| (size * 1e9) as u64);
        let see = |card: u64, memory: u64| -> String {
            let card = Card { memory: card * GIB, ..Card::default() };
            let machine = Machine::new(vec![card], memory * GIB);
            models.iter().map(|size| ["K", "R", "-"][machine.fit(*size) as usize]).collect()
        };
        assert_eq!(see(0, 16), "RR---");
        assert_eq!(see(6, 16), "RR---");
        assert_eq!(see(8, 16), "KRR--");
        assert_eq!(see(12, 32), "KKRR-");
        assert_eq!(see(16, 32), "KKRR-");
        // The fourth one leaves no room for Windows itself, so a smaller one is offered.
        assert_eq!(see(24, 32), "KKKRR");
        assert_eq!(see(32, 64), "KKKKR");
        assert_eq!(see(96, 32), "KKKKK");
    }

    #[test]
    fn says_what_still_fits() {
        let largest = Machine::largest(16 * GIB, 16 * GIB).unwrap();
        let machine = Machine::new(vec![Card { memory: 16 * GIB, ..Card::default() }], GIB);
        assert_eq!(machine.fit(largest), Fit::Card);
        assert_ne!(machine.fit(largest + largest / 100), Fit::Card);
        assert_eq!(Machine::largest(16 * GIB, GIB), Some(0));
        assert_eq!(Machine::largest(2 * GIB, 2 * GIB), None);
    }

    #[test]
    fn small_shares_are_no_card_and_cards_are_not_added_up() {
        let card = |memory| Card { memory: memory * GIB, ..Card::default() };
        assert!(Machine::new(vec![card(2)], GIB).card.is_none());
        assert!(Machine::new(vec![], GIB).card.is_none());
        let two = Machine::new(vec![card(8), card(12), card(2)], GIB);
        assert_eq!(two.card.unwrap().memory, 12 * GIB);
    }

    #[test]
    fn reads_this_computer() {
        assert!(memory() > GIB);
        // A computer without any card is fine, one with a nameless card is not.
        assert!(adapters().iter().all(|card| !card.name.is_empty() && card.memory < 4096 * GIB));
    }
}
