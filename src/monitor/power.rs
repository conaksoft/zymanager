//! Clock speeds and power draw on Apple silicon, from the same IOReport counters `powermetrics` uses,
//! but without needing administrator rights. On Intel Macs these values are simply left out.

use std::ffi::{CStr, c_void};

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_foundation::{NSArray, NSData, NSMutableDictionary, NSString};

use crate::monitor::sys::{self, Dict, IoEntry};

const LIBRARY: Option<&CStr> = Some(c"/usr/lib/libIOReport.dylib");

type Object = *mut AnyObject;
type Item<'a> = &'a AnyObject;

/// The functions used from the library; looked up at run time because it's private.
#[derive(Clone, Copy)]
struct Api {
    copy_group: unsafe extern "C" fn(&NSString, Option<&NSString>, u64, u64, u64) -> Object,
    merge: unsafe extern "C" fn(Item, Item, *const c_void),
    subscribe: unsafe extern "C" fn(*const c_void, Item, *mut Object, u64, *const c_void) -> Object,
    sample: unsafe extern "C" fn(Item, Item, *const c_void) -> Object,
    delta: unsafe extern "C" fn(Item, Item, *const c_void) -> Object,
    group: unsafe extern "C" fn(Item) -> Option<&NSString>,
    channel: unsafe extern "C" fn(Item) -> Option<&NSString>,
    unit: unsafe extern "C" fn(Item) -> Option<&NSString>,
    value: unsafe extern "C" fn(Item, i32) -> i64,
    state_count: unsafe extern "C" fn(Item) -> i32,
    state_name: unsafe extern "C" fn(Item, i32) -> Option<&NSString>,
    residency: unsafe extern "C" fn(Item, i32) -> i64,
}

impl Api {
    fn load() -> Option<Api> {
        Some(Api {
            copy_group: sys::symbol(LIBRARY, c"IOReportCopyChannelsInGroup")?,
            merge: sys::symbol(LIBRARY, c"IOReportMergeChannels")?,
            subscribe: sys::symbol(LIBRARY, c"IOReportCreateSubscription")?,
            sample: sys::symbol(LIBRARY, c"IOReportCreateSamples")?,
            delta: sys::symbol(LIBRARY, c"IOReportCreateSamplesDelta")?,
            group: sys::symbol(LIBRARY, c"IOReportChannelGetGroup")?,
            channel: sys::symbol(LIBRARY, c"IOReportChannelGetChannelName")?,
            unit: sys::symbol(LIBRARY, c"IOReportChannelGetUnitLabel")?,
            value: sys::symbol(LIBRARY, c"IOReportSimpleGetIntegerValue")?,
            state_count: sys::symbol(LIBRARY, c"IOReportStateGetCount")?,
            state_name: sys::symbol(LIBRARY, c"IOReportStateGetNameForIndex")?,
            residency: sys::symbol(LIBRARY, c"IOReportStateGetResidency")?,
        })
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Power {
    pub cpu_mhz: Option<f32>,
    pub gpu_mhz: Option<f32>,
    pub cpu_watts: Option<f32>,
    pub gpu_watts: Option<f32>,
}

pub struct PowerReader {
    api: Api,
    subscription: Retained<AnyObject>,
    channels: Retained<AnyObject>,
    last: Retained<AnyObject>,
    clocks: Clocks,
}

/// Clock of each performance state in MHz, slowest first.
#[derive(Clone, Debug, Default)]
pub struct Clocks {
    pub efficiency: Vec<f32>,
    pub performance: Vec<f32>,
    pub gpu: Vec<f32>,
}

impl Clocks {
    pub fn read() -> Clocks {
        let mut clocks = Clocks::default();
        for entry in IoEntry::of_class("AppleARMIODevice") {
            let Some(properties) = entry.properties() else { continue };
            let states = |key| {
                let data = sys::get(&properties, key).and_then(|d| d.downcast::<NSData>().ok());
                data.map(|d| parse_states(&d.to_vec())).unwrap_or_default()
            };
            let performance = states("voltage-states5-sram");
            if !performance.is_empty() {
                clocks = Clocks { efficiency: states("voltage-states1-sram"), performance, gpu: states("voltage-states9") };
                break;
            }
        }
        clocks
    }
}

/// Pairs of (frequency, voltage). Older chips store Hz; from M4 on it's kHz, since 4.5 GHz doesn't fit in 32 bits.
fn parse_states(data: &[u8]) -> Vec<f32> {
    let raw: Vec<u32> = data.chunks_exact(8).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).filter(|f| *f > 0).collect();
    let scale = if raw.iter().any(|f| *f > 100_000_000) { 1e6 } else { 1e3 };
    raw.into_iter().map(|f| f as f32 / scale).collect()
}

impl PowerReader {
    pub fn new() -> Option<PowerReader> {
        let api = Api::load()?;
        let clocks = Clocks::read();
        if clocks.performance.is_empty() {
            return None;
        }
        // SAFETY: create/copy-rule functions of the library, checked for null.
        unsafe {
            let group = |name: &str, sub: Option<&str>| {
                let sub = sub.map(NSString::from_str);
                Retained::from_raw((api.copy_group)(&NSString::from_str(name), sub.as_deref(), 0, 0, 0))
            };
            let all = group("Energy Model", None)?;
            for (name, sub) in [("CPU Stats", "CPU Core Performance States"), ("GPU Stats", "GPU Performance States")] {
                if let Some(more) = group(name, Some(sub)) {
                    (api.merge)(&all, &more, std::ptr::null());
                }
            }
            let dict = all.downcast::<objc2_foundation::NSDictionary>().ok()?;
            let channels: Retained<AnyObject> = Retained::cast_unchecked(NSMutableDictionary::dictionaryWithDictionary(&dict));
            let mut subscribed = std::ptr::null_mut();
            let subscription = Retained::from_raw((api.subscribe)(std::ptr::null(), &channels, &mut subscribed, 0, std::ptr::null()))?;
            drop(Retained::from_raw(subscribed));
            let last = Retained::from_raw((api.sample)(&subscription, &channels, std::ptr::null()))?;
            Some(PowerReader { api, subscription, channels, last, clocks })
        }
    }

    /// Averages since the previous call.
    pub fn read(&mut self, seconds: f64) -> Power {
        let api = self.api;
        // SAFETY: as above; the delta holds an "IOReportChannels" array of channel dictionaries.
        let items = unsafe {
            let Some(now) = Retained::from_raw((api.sample)(&self.subscription, &self.channels, std::ptr::null())) else {
                return Power::default();
            };
            let delta = sys::take_dict((api.delta)(&self.last, &now, std::ptr::null()));
            self.last = now;
            delta.and_then(|d: Retained<Dict>| sys::get(&d, "IOReportChannels")).and_then(|a| a.downcast::<NSArray>().ok())
        };
        let mut power = Power::default();
        // Clock × time in each state, over all cores.
        let mut cpu_clock = (0.0, 0.0);
        for item in items.iter().flat_map(|a| a.iter()) {
            unsafe {
                let text = |s: Option<&NSString>| s.map(|s| s.to_string()).unwrap_or_default();
                let channel = text((api.channel)(&item));
                match text((api.group)(&item)).as_str() {
                    "Energy Model" => {
                        let scale = match text((api.unit)(&item)).trim() {
                            "mJ" => 1e3,
                            "uJ" => 1e6,
                            "nJ" => 1e9,
                            _ => continue,
                        };
                        let watts = ((api.value)(&item, 0) as f64 / scale / seconds) as f32;
                        // Ultra chips report one per die ("DIE_1_CPU Energy").
                        if channel.ends_with("CPU Energy") {
                            power.cpu_watts = Some(power.cpu_watts.unwrap_or(0.0) + watts);
                        } else if channel == "GPU Energy" {
                            power.gpu_watts = Some(watts);
                        }
                    }
                    "CPU Stats" => {
                        let table = if channel.starts_with('P') { &self.clocks.performance } else { &self.clocks.efficiency };
                        let (sum, time) = self.weighted_clock(&item, table);
                        cpu_clock = (cpu_clock.0 + sum, cpu_clock.1 + time);
                    }
                    "GPU Stats" if channel == "GPUPH" => {
                        let (sum, time) = self.weighted_clock(&item, &self.clocks.gpu);
                        power.gpu_mhz = Some(if time > 0.0 { (sum / time) as f32 } else { 0.0 });
                    }
                    _ => {}
                }
            }
        }
        if cpu_clock.1 > 0.0 {
            power.cpu_mhz = Some((cpu_clock.0 / cpu_clock.1) as f32);
        }
        power
    }

    /// (Σ clock × time, Σ time) over the states in which the core was running.
    unsafe fn weighted_clock(&self, item: &AnyObject, clocks: &[f32]) -> (f64, f64) {
        let api = self.api;
        let (mut sum, mut time, mut state) = (0.0, 0.0, 0);
        for i in 0..unsafe { (api.state_count)(item) } {
            let name = unsafe { (api.state_name)(item, i) }.map(|n| n.to_string()).unwrap_or_default();
            if matches!(name.as_str(), "IDLE" | "DOWN" | "OFF") {
                continue;
            }
            let ran = unsafe { (api.residency)(item, i) } as f64;
            if let Some(mhz) = clocks.get(state) {
                sum += *mhz as f64 * ran;
                time += ran;
            }
            state += 1;
        }
        (sum, time)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_clock_tables_in_hz_and_khz() {
        let table = |values: &[u32]| values.iter().flat_map(|v| [v.to_le_bytes(), [0; 4]].concat()).collect::<Vec<u8>>();
        assert_eq!(parse_states(&table(&[0, 660_000_000, 3_504_000_000])), [660.0, 3504.0]);
        assert_eq!(parse_states(&table(&[1_260_000, 4_512_000])), [1260.0, 4512.0]);
    }
}
