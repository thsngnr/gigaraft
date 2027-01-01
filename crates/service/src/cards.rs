// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
//! Watches the graphics cards: what they are, how busy and how warm they are, and who uses them.
//! Windows knows a little about every card, the driver of NVIDIA much more about its own. Nothing
//! of it is ever sent anywhere.

use std::collections::{BTreeMap, HashMap};
use std::ffi::{CString, c_char, c_void};
use std::ptr::{null, null_mut};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{Value, json};
use windows_sys::Wdk::Graphics::Direct3D::{
    D3DKMT_ADAPTER_PERFDATA, D3DKMT_ADAPTERADDRESS, D3DKMT_CLOSEADAPTER,
    D3DKMT_OPENADAPTERFROMLUID, D3DKMT_QUERYADAPTERINFO, D3DKMTCloseAdapter,
    D3DKMTOpenAdapterFromLuid, D3DKMTQueryAdapterInfo, KMTQAITYPE_ADAPTERADDRESS,
    KMTQAITYPE_ADAPTERPERFDATA, KMTQUERYADAPTERINFOTYPE,
};
use windows_sys::Win32::Foundation::{CloseHandle, LUID};
use windows_sys::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows_sys::Win32::System::Performance::{
    PDH_FMT, PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_FMT_LARGE, PDH_HCOUNTER, PDH_HQUERY,
    PDH_MORE_DATA, PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData,
    PdhGetFormattedCounterArrayW, PdhOpenQueryW,
};
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};

use crate::machine::{Card, Machine, adapters};

/// A program that holds less is not worth a line.
const SMALLEST_SHARE: u64 = 64 << 20;
const MOST_PROGRAMS: usize = 6;
/// How long to wait before everything is opened again because a card does not answer any more.
const PATIENCE: Duration = Duration::from_secs(10);

/// What does not change while the card is in the computer.
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct Facts {
    driver: Option<String>,
    architecture: Option<&'static str>,
    cores: Option<u32>,
    /// In bits.
    bus: Option<u32>,
    cuda: Option<String>,
    firmware: Option<String>,
    /// In MHz.
    fastest: Option<u32>,
    fastest_memory: Option<u32>,
    lanes: Option<u32>,
    generation: Option<u32>,
}

/// What is true right now. Whatever the card does not tell is missing.
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct Live {
    /// In percent.
    load: Option<f64>,
    used: Option<u64>,
    /// What the card uses of the ordinary memory, which is much slower.
    shared: Option<u64>,
    total: Option<u64>,
    /// In degrees Celsius.
    temperature: Option<f64>,
    /// In watts.
    power: Option<f64>,
    power_limit: Option<f64>,
    /// In percent of what the card may take, if it does not say watts.
    power_share: Option<f64>,
    /// In MHz.
    clock: Option<u32>,
    memory_clock: Option<u32>,
    /// In percent.
    fan: Option<u32>,
    turns: Option<u32>,
    lanes: Option<u32>,
    generation: Option<u32>,
    /// `heat` or `power`, if that keeps the card from being faster.
    held_back: Option<&'static str>,
}

#[derive(Debug, PartialEq, Serialize)]
struct Program {
    name: String,
    memory: u64,
}

struct Watched {
    card: Card,
    facts: Facts,
    nvidia: Option<Device>,
}

struct Watch {
    cards: Vec<Watched>,
    counters: Option<Counters>,
    nvidia: Option<Nvidia>,
    since: Instant,
}

/// Takes a few milliseconds.
pub fn describe() -> Value {
    static WATCH: Mutex<Option<Watch>> = Mutex::new(None);
    // For trying out a card that is busy or hot: a file with the same content as the answer.
    let scene = std::env::var("DM_CARDS").ok().and_then(|path| std::fs::read(path).ok());
    if let Some(scene) = scene.and_then(|scene| serde_json::from_slice(&scene).ok()) {
        return scene;
    }
    if let Some(card) = Machine::pretended() {
        let cards: Vec<_> = card.into_iter().map(|card| plain(&card)).collect();
        return json!({ "cards": cards });
    }
    let mut watch = WATCH.lock().unwrap_or_else(PoisonError::into_inner);
    let present = adapters();
    // After another card, a new driver or a long sleep everything is looked up again.
    let is_known = watch.as_ref().is_some_and(|watch| {
        let known = watch.cards.iter().map(|watched| watched.card.luid);
        known.eq(present.iter().map(|card| card.luid))
            && (watch.answers() || watch.since.elapsed() < PATIENCE)
    });
    if !is_known {
        *watch = None;
    }
    watch.get_or_insert_with(|| Watch::new(present)).describe()
}

fn plain(card: &Card) -> Value {
    let live = Live::default();
    json!({ "id": "", "name": card.name, "maker": card.maker(), "memory": card.memory,
            "facts": Facts::default(), "live": live, "programs": [], "room": room(card, &live) })
}

/// The largest text model that fits entirely on the card as it is now.
fn room(card: &Card, live: &Live) -> Option<u64> {
    let (total, used) = (live.total.unwrap_or(card.memory), live.used?);
    Machine::largest(total, total.saturating_sub(used))
}

impl Watch {
    fn new(cards: Vec<Card>) -> Self {
        let nvidia = cards.iter().any(|card| card.vendor == NVIDIA).then(Nvidia::load).flatten();
        let cards = cards
            .into_iter()
            .map(|card| {
                let device = nvidia.as_ref().filter(|_| card.vendor == NVIDIA).and_then(|nvidia| {
                    let place: D3DKMT_ADAPTERADDRESS = ask(card.luid)?;
                    nvidia.device(&place)
                });
                let mut facts = match (&nvidia, device) {
                    (Some(nvidia), Some(device)) => nvidia.facts(device),
                    _ => Facts::default(),
                };
                facts.driver = facts.driver.or_else(|| card.driver.clone());
                Watched { card, facts, nvidia: device }
            })
            .collect();
        Self { cards, counters: Counters::open(), nvidia, since: Instant::now() }
    }

    fn answers(&self) -> bool {
        self.counters.is_some()
            && self.cards.iter().filter(|watched| watched.card.vendor == NVIDIA).all(|watched| {
                let memory = self.nvidia.as_ref().zip(watched.nvidia);
                memory.is_some_and(|(nvidia, device)| nvidia.memory(device).is_some())
            })
    }

    fn describe(&self) -> Value {
        let seen = self.counters.as_ref().map(Counters::read).unwrap_or_default();
        let cards: Vec<_> = self
            .cards
            .iter()
            .map(|Watched { card, facts, nvidia }| {
                let mut live = from_windows(card.luid, &seen);
                if let (Some(nvidia), Some(device)) = (&self.nvidia, *nvidia) {
                    nvidia.look(device, &mut live);
                }
                let programs = programs(card.luid, &seen.shares, name_of);
                json!({ "id": format!("{:x}", card.luid), "name": card.name,
                        "maker": card.maker(), "memory": card.memory, "facts": facts, "live": live, "programs": programs,
                        "room": room(card, &live) })
            })
            .collect();
        json!({ "cards": cards })
    }
}

fn from_windows(luid: u64, seen: &Seen) -> Live {
    let mut live = Live {
        load: seen.loads.get(&luid).copied(),
        used: seen.used.get(&luid).copied(),
        shared: seen.shared.get(&luid).copied(),
        ..Live::default()
    };
    if let Some(data) = ask::<D3DKMT_ADAPTER_PERFDATA>(luid) {
        // Zero means that the driver does not say.
        let said = |value: u32| (value > 0).then_some(value);
        live.temperature = said(data.Temperature).map(|tenths| f64::from(tenths) / 10.0);
        live.power_share = said(data.Power).map(|tenths| f64::from(tenths) / 10.0);
        live.turns = said(data.FanRPM);
        live.memory_clock = u32::try_from(data.MemoryFrequency / 1_000_000).ok().and_then(said);
    }
    live
}

/// Questions that Windows makes every driver answer.
///
/// # Safety
/// The driver must fill in this structure, for which every content is valid, when it is asked
/// with this number.
unsafe trait Answer: Default {
    const QUESTION: KMTQUERYADAPTERINFOTYPE;
}

unsafe impl Answer for D3DKMT_ADAPTERADDRESS {
    const QUESTION: KMTQUERYADAPTERINFOTYPE = KMTQAITYPE_ADAPTERADDRESS;
}

unsafe impl Answer for D3DKMT_ADAPTER_PERFDATA {
    const QUESTION: KMTQUERYADAPTERINFOTYPE = KMTQAITYPE_ADAPTERPERFDATA;
}

fn ask<T: Answer>(luid: u64) -> Option<T> {
    let mut answer = T::default();
    let mut open = D3DKMT_OPENADAPTERFROMLUID {
        AdapterLuid: LUID { LowPart: luid as u32, HighPart: (luid >> 32) as i32 },
        hAdapter: 0,
    };
    // SAFETY: every structure lives until the calls end, the answer has the size that is given,
    // and the adapter is closed exactly once.
    unsafe {
        if D3DKMTOpenAdapterFromLuid(&mut open) < 0 {
            return None;
        }
        let mut query = D3DKMT_QUERYADAPTERINFO {
            hAdapter: open.hAdapter,
            Type: T::QUESTION,
            pPrivateDriverData: (&raw mut answer).cast(),
            PrivateDriverDataSize: size_of::<T>() as u32,
        };
        let result = D3DKMTQueryAdapterInfo(&mut query);
        D3DKMTCloseAdapter(&D3DKMT_CLOSEADAPTER { hAdapter: open.hAdapter });
        (result >= 0).then_some(answer)
    }
}

/// What the performance counters of Windows say, by the number of the card.
#[derive(Default)]
struct Seen {
    loads: HashMap<u64, f64>,
    used: HashMap<u64, u64>,
    shared: HashMap<u64, u64>,
    /// Process, card, bytes.
    shares: Vec<(u32, u64, u64)>,
}

struct Counters {
    query: PDH_HQUERY,
    engines: Option<PDH_HCOUNTER>,
    memory: Option<PDH_HCOUNTER>,
    shared: Option<PDH_HCOUNTER>,
    shares: Option<PDH_HCOUNTER>,
}

// SAFETY: the handles may be used from any thread, and the lock lets only one at a time.
unsafe impl Send for Counters {}

impl Counters {
    fn open() -> Option<Self> {
        let mut query = null_mut();
        // SAFETY: the handles are only used if the calls have filled them in.
        unsafe {
            if PdhOpenQueryW(null(), 0, &mut query) != 0 {
                return None;
            }
            let add = |path: &str| {
                let mut counter = null_mut();
                let result = PdhAddEnglishCounterW(query, wide(path).as_ptr(), 0, &mut counter);
                (result == 0).then_some(counter)
            };
            let counters = Self {
                query,
                engines: add(r"\GPU Engine(*)\Utilization Percentage"),
                memory: add(r"\GPU Adapter Memory(*)\Dedicated Usage"),
                shared: add(r"\GPU Adapter Memory(*)\Shared Usage"),
                shares: add(r"\GPU Process Memory(*)\Dedicated Usage"),
            };
            // The load is the difference between two moments.
            PdhCollectQueryData(query);
            std::thread::sleep(std::time::Duration::from_millis(150));
            Some(counters)
        }
    }

    fn read(&self) -> Seen {
        // SAFETY: the query is open.
        if unsafe { PdhCollectQueryData(self.query) } != 0 {
            return Seen::default();
        }
        let mut seen = Seen::default();
        // Like the Task Manager: what all programs do with one part of the card adds up, and the
        // busiest part counts.
        let mut engines: HashMap<(u64, String), f64> = HashMap::new();
        for (name, load) in values(self.engines, PDH_FMT_DOUBLE) {
            let part = name.split("_phys_").nth(1).unwrap_or_default();
            if let Some(card) = card_in(&name) {
                *engines.entry((card, part.to_owned())).or_default() += load;
            }
        }
        for ((card, _), load) in engines {
            let busiest = seen.loads.entry(card).or_default();
            *busiest = busiest.max(load.min(100.0));
        }
        for (counter, sums) in [(self.memory, &mut seen.used), (self.shared, &mut seen.shared)] {
            for (name, bytes) in values(counter, PDH_FMT_LARGE) {
                if let Some(card) = card_in(&name) {
                    *sums.entry(card).or_default() += bytes as u64;
                }
            }
        }
        for (name, bytes) in values(self.shares, PDH_FMT_LARGE) {
            let process = name.strip_prefix("pid_").and_then(|rest| rest.split('_').next());
            if let (Some(process), Some(card)) =
                (process.and_then(|process| process.parse().ok()), card_in(&name))
            {
                seen.shares.push((process, card, bytes as u64));
            }
        }
        seen
    }
}

impl Drop for Counters {
    fn drop(&mut self) {
        // SAFETY: the query is open, and nobody can use it after this.
        unsafe { PdhCloseQuery(self.query) };
    }
}

/// The number of the card in a name like `pid_12_luid_0x00000000_0x000152D7_phys_0`.
fn card_in(name: &str) -> Option<u64> {
    let mut parts = name.split("luid_").nth(1)?.split('_');
    let mut next = || u64::from_str_radix(parts.next()?.strip_prefix("0x")?, 16).ok();
    Some(next()? << 32 | next()?)
}

fn values(counter: Option<PDH_HCOUNTER>, format: PDH_FMT) -> Vec<(String, f64)> {
    let Some(counter) = counter else { return Vec::new() };
    let (mut size, mut count) = (0, 0);
    // SAFETY: the first call only asks for the size. The buffer is as large as the second call is
    // told and lies as the structures need it. The names point into the buffer.
    unsafe {
        if PdhGetFormattedCounterArrayW(counter, format, &mut size, &mut count, null_mut())
            != PDH_MORE_DATA
        {
            return Vec::new();
        }
        let mut buffer = vec![0u64; (size as usize).div_ceil(8)];
        let items = buffer.as_mut_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>();
        if PdhGetFormattedCounterArrayW(counter, format, &mut size, &mut count, items) != 0 {
            return Vec::new();
        }
        std::slice::from_raw_parts(items, count as usize)
            .iter()
            .filter(|item| item.FmtValue.CStatus <= 1)
            .map(|item| {
                let length = (0..).take_while(|at| *item.szName.add(*at) != 0).count();
                let name = std::slice::from_raw_parts(item.szName, length);
                let value = match format {
                    PDH_FMT_LARGE => item.FmtValue.Anonymous.largeValue as f64,
                    _ => item.FmtValue.Anonymous.doubleValue,
                };
                (String::from_utf16_lossy(name), value.max(0.0))
            })
            .collect()
    }
}

/// Who holds the memory of the card, the largest first. A browser has many processes.
fn programs(
    luid: u64,
    shares: &[(u32, u64, u64)],
    name: impl Fn(u32) -> Option<String>,
) -> Vec<Program> {
    let mut sums: BTreeMap<String, u64> = BTreeMap::new();
    for (process, _, bytes) in shares.iter().filter(|(_, card, bytes)| *card == luid && *bytes > 0)
    {
        if let Some(name) = name(*process) {
            *sums.entry(name).or_default() += bytes;
        }
    }
    let mut programs: Vec<_> = sums
        .into_iter()
        .filter(|(_, memory)| *memory >= SMALLEST_SHARE)
        .map(|(name, memory)| Program { name, memory })
        .collect();
    programs.sort_by_key(|program| std::cmp::Reverse(program.memory));
    programs.truncate(MOST_PROGRAMS);
    programs
}

fn name_of(process: u32) -> Option<String> {
    let mut path = [0u16; 1024];
    let mut length = path.len() as u32;
    // SAFETY: the handle is closed once, and the length is that of the buffer.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, process);
        if handle.is_null() {
            return None;
        }
        let result = QueryFullProcessImageNameW(handle, 0, path.as_mut_ptr(), &mut length);
        CloseHandle(handle);
        if result == 0 {
            return None;
        }
    }
    let path = String::from_utf16_lossy(&path[..length as usize]);
    Some(std::path::Path::new(&path).file_stem()?.to_str()?.to_owned())
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

type Device = *mut c_void;

// SAFETY: a device is only a number for the driver, which may be asked from any thread.
unsafe impl Send for Watched {}

/// The management library that comes with every NVIDIA driver (NVML).
struct Nvidia {
    library: *mut c_void,
}

// SAFETY: the library may be used from any thread.
unsafe impl Send for Nvidia {}

#[repr(C)]
#[derive(Default)]
struct Memory {
    total: u64,
    free: u64,
    used: u64,
}

#[repr(C)]
#[derive(Default)]
struct Busy {
    card: u32,
    memory: u32,
}

const NVIDIA: u32 = 0x10de;
const CORE: u32 = 0;
const MEMORY: u32 = 2;
const HEAT: u64 = 0x20 | 0x40;
const POWER: u64 = 0x04 | 0x80;

impl Nvidia {
    fn load() -> Option<Self> {
        // SAFETY: only the file in the folder of Windows is accepted. It stays loaded.
        unsafe {
            let name = wide("nvml.dll");
            let library = LoadLibraryExW(name.as_ptr(), null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
            if library.is_null() {
                return None;
            }
            let start = GetProcAddress(library, c"nvmlInit_v2".as_ptr().cast())?;
            let start: unsafe extern "C" fn() -> i32 = std::mem::transmute(start);
            (start() == 0).then_some(Self { library })
        }
    }

    /// SAFETY: `F` must be the type of the function with this name.
    unsafe fn function<F: Copy>(&self, name: *const c_char) -> Option<F> {
        const { assert!(size_of::<F>() == size_of::<*const c_void>()) };
        unsafe {
            let found = GetProcAddress(self.library, name.cast())?;
            Some(std::mem::transmute_copy(&found))
        }
    }

    /// One question that is answered with one value. SAFETY: the function with this name must take
    /// the device and a place for a `T`.
    unsafe fn ask<T: Default>(&self, device: Device, name: &std::ffi::CStr) -> Option<T> {
        let mut answer = T::default();
        unsafe {
            let function: unsafe extern "C" fn(Device, *mut T) -> i32 =
                self.function(name.as_ptr())?;
            (function(device, &mut answer) == 0).then_some(answer)
        }
    }

    /// The same with a choice in the middle. SAFETY: as above, with a number between them.
    unsafe fn pick(&self, device: Device, name: &std::ffi::CStr, which: u32) -> Option<u32> {
        let mut answer = 0;
        unsafe {
            let function: unsafe extern "C" fn(Device, u32, *mut u32) -> i32 =
                self.function(name.as_ptr())?;
            (function(device, which, &mut answer) == 0).then_some(answer)
        }
    }

    fn memory(&self, device: Device) -> Option<Memory> {
        // SAFETY: name and type are those of the documentation.
        unsafe { self.ask(device, c"nvmlDeviceGetMemoryInfo") }
    }

    fn device(&self, place: &D3DKMT_ADAPTERADDRESS) -> Option<Device> {
        let place = format!("{:08X}:{:02X}:{:02X}.0", 0, place.BusNumber, place.DeviceNumber);
        let place = CString::new(place).ok()?;
        let mut device = null_mut();
        // SAFETY: the types are those of the documentation.
        unsafe {
            let function: unsafe extern "C" fn(*const c_char, *mut Device) -> i32 =
                self.function(c"nvmlDeviceGetHandleByPciBusId_v2".as_ptr())?;
            (function(place.as_ptr(), &mut device) == 0).then_some(device)
        }
    }

    fn facts(&self, device: Device) -> Facts {
        // SAFETY: names and types are those of the documentation, and texts end within the buffer.
        unsafe {
            let text = |answer: [u8; 96]| {
                let end = answer.iter().position(|byte| *byte == 0)?;
                let text = String::from_utf8_lossy(&answer[..end]).into_owned();
                (!text.is_empty()).then_some(text)
            };
            let driver = || {
                let mut answer = [0u8; 96];
                let function: unsafe extern "C" fn(*mut u8, u32) -> i32 =
                    self.function(c"nvmlSystemGetDriverVersion".as_ptr())?;
                (function(answer.as_mut_ptr(), 96) == 0).then(|| text(answer))?
            };
            let firmware = || {
                let mut answer = [0u8; 96];
                let function: unsafe extern "C" fn(Device, *mut u8, u32) -> i32 =
                    self.function(c"nvmlDeviceGetVbiosVersion".as_ptr())?;
                (function(device, answer.as_mut_ptr(), 96) == 0).then(|| text(answer))?
            };
            let cuda = || {
                let mut answer = 0i32;
                let function: unsafe extern "C" fn(*mut i32) -> i32 =
                    self.function(c"nvmlSystemGetCudaDriverVersion_v2".as_ptr())?;
                (function(&mut answer) == 0)
                    .then(|| format!("{}.{}", answer / 1000, answer % 1000 / 10))
            };
            Facts {
                driver: driver(),
                firmware: firmware(),
                cuda: cuda(),
                architecture: self
                    .ask::<u32>(device, c"nvmlDeviceGetArchitecture")
                    .and_then(architecture),
                cores: self.ask(device, c"nvmlDeviceGetNumGpuCores"),
                bus: self.ask(device, c"nvmlDeviceGetMemoryBusWidth"),
                fastest: self.pick(device, c"nvmlDeviceGetMaxClockInfo", CORE),
                fastest_memory: self.pick(device, c"nvmlDeviceGetMaxClockInfo", MEMORY),
                lanes: self.ask(device, c"nvmlDeviceGetMaxPcieLinkWidth"),
                generation: self.ask(device, c"nvmlDeviceGetMaxPcieLinkGeneration"),
            }
        }
    }

    /// Replaces what Windows says by what the card itself says.
    fn look(&self, device: Device, live: &mut Live) {
        // SAFETY: names and types are those of the documentation.
        unsafe {
            if let Some(busy) = self.ask::<Busy>(device, c"nvmlDeviceGetUtilizationRates") {
                live.load = Some(busy.card.into());
            }
            if let Some(memory) = self.memory(device) {
                (live.used, live.total) = (Some(memory.used), Some(memory.total));
            }
            if let Some(degrees) = self.pick(device, c"nvmlDeviceGetTemperature", 0) {
                live.temperature = Some(degrees.into());
            }
            let watts = |milliwatts: u32| f64::from(milliwatts) / 1000.0;
            live.power = self.ask(device, c"nvmlDeviceGetPowerUsage").map(watts);
            live.power_limit = self.ask(device, c"nvmlDeviceGetEnforcedPowerLimit").map(watts);
            live.clock = self.pick(device, c"nvmlDeviceGetClockInfo", CORE);
            live.memory_clock =
                self.pick(device, c"nvmlDeviceGetClockInfo", MEMORY).or(live.memory_clock);
            live.fan = self.ask(device, c"nvmlDeviceGetFanSpeed");
            live.lanes = self.ask(device, c"nvmlDeviceGetCurrPcieLinkWidth");
            live.generation = self.ask(device, c"nvmlDeviceGetCurrPcieLinkGeneration");
            let reasons = self.ask::<u64>(device, c"nvmlDeviceGetCurrentClocksThrottleReasons");
            live.held_back = reasons.and_then(held_back);
        }
    }
}

impl Drop for Nvidia {
    fn drop(&mut self) {
        // SAFETY: it was started, and nobody can ask it after this. The library itself stays.
        unsafe {
            if let Some(stop) =
                self.function::<unsafe extern "C" fn() -> i32>(c"nvmlShutdown".as_ptr())
            {
                stop();
            }
        }
    }
}

fn held_back(reasons: u64) -> Option<&'static str> {
    if reasons & HEAT != 0 { Some("heat") } else { (reasons & POWER != 0).then_some("power") }
}

fn architecture(number: u32) -> Option<&'static str> {
    const NAMES: [&str; 9] = [
        "Kepler",
        "Maxwell",
        "Pascal",
        "Volta",
        "Turing",
        "Ampere",
        "Ada Lovelace",
        "Hopper",
        "Blackwell",
    ];
    NAMES.get(usize::try_from(number).ok()?.checked_sub(2)?).copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_names_of_counters() {
        let name = "pid_12_luid_0x00000001_0x000152D7_phys_0_eng_3_engtype_Copy";
        assert_eq!(card_in(name), Some(0x1_0001_52d7));
        assert_eq!(card_in("pid_12"), None);
    }

    #[test]
    fn adds_up_programs() {
        let mb = 1 << 20;
        let shares =
            [(1, 7, 300 * mb), (2, 7, 200 * mb), (3, 7, 400 * mb), (4, 8, 900 * mb), (5, 7, mb)];
        let name = |process| {
            Some(["", "browser", "browser", "chat", "other", "small"][process as usize].into())
        };
        let found = programs(7, &shares, name);
        let of = |name: &str, memory| Program { name: name.into(), memory: memory * mb };
        assert_eq!(found, [of("browser", 500), of("chat", 400)]);
    }

    #[test]
    fn understands_the_driver() {
        assert_eq!(
            (held_back(1), held_back(4), held_back(0x44)),
            (None, Some("power"), Some("heat"))
        );
        assert_eq!(
            (architecture(10), architecture(1), architecture(99)),
            (Some("Blackwell"), None, None)
        );
    }

    #[test]
    fn reads_this_computer() {
        // There may be no card at all. What there is must make sense.
        for _ in 0..2 {
            for card in describe()["cards"].as_array().unwrap() {
                let live = &card["live"];
                assert!(
                    live["load"].as_f64().is_none_or(|load| (0.0..=100.0).contains(&load)),
                    "{card}"
                );
                assert!(
                    live["temperature"].as_f64().is_none_or(|t| (1.0..130.0).contains(&t)),
                    "{card}"
                );
                assert!(
                    live["used"].as_u64() <= live["total"].as_u64().or(Some(u64::MAX)),
                    "{card}"
                );
            }
        }
    }
}
