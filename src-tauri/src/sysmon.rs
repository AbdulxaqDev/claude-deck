//! System monitor: CPU, memory, GPU, network, temperatures and the busiest
//! processes. Nothing runs in the background: the UI asks for a sample about
//! once a second while the monitor is on screen, and each sample is measured
//! against the previous one. No root needed and no helper processes.
//!
//! macOS sources: `host_processor_info` (per-core load), `host_statistics64`
//! (memory, like Activity Monitor), sysctl (swap, memory pressure, network
//! counters), IOKit `IOAccelerator` → `PerformanceStatistics` (GPU) and the
//! IOHIDEventSystemClient temperature sensors (Apple Silicon).

use serde::Serialize;
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager};

/// Rows per "top processes" list.
const TOP: usize = 8;
/// Previous readings older than this are not used for rates (the monitor was hidden).
const STALE: Duration = Duration::from_secs(5);
/// Temperatures change slowly and cost ~40 ms to read, so they are re-read less often.
const TEMPS_EVERY: Duration = Duration::from_secs(3);
/// How long to measure when there is no fresh previous reading.
const BASELINE: Duration = Duration::from_millis(250);

#[derive(Serialize, Default, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub chip: String,
    pub logical_cores: u32,
    pub perf_cores: u32,
    pub eff_cores: u32,
    pub gpu_cores: Option<u32>,
    pub cpu: Option<Cpu>,
    pub mem: Option<Mem>,
    pub swap: Option<Swap>,
    pub gpu: Option<Gpu>,
    pub net: Option<Net>,
    pub temps: Vec<TempGroup>,
    pub procs: Option<Procs>,
}

#[derive(Serialize, Default, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Cpu {
    /// Busy share of all cores, 0–100.
    pub total: f64,
    pub user: f64,
    pub system: f64,
    /// Busy share per core, 0–100.
    pub cores: Vec<f64>,
}

#[derive(Serialize, Default, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Mem {
    pub total: u64,
    /// App + wired + compressed, as Activity Monitor's "Memory Used".
    pub used: u64,
    pub app: u64,
    pub wired: u64,
    pub compressed: u64,
    /// Files kept in memory; macOS frees them when needed.
    pub cached: u64,
    /// Memory pressure 0–100 (100 − the kernel's "memory free" level), if known.
    pub pressure: Option<f64>,
    /// "normal", "warn" or "critical".
    pub level: String,
}

#[derive(Serialize, Default, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Swap {
    pub total: u64,
    pub used: u64,
}

#[derive(Serialize, Default, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Gpu {
    /// 0–100.
    pub util: f64,
    pub renderer: Option<f64>,
    pub tiler: Option<f64>,
    /// Memory the GPU uses right now (bytes, shared with the CPU).
    pub mem_used: Option<u64>,
}

#[derive(Serialize, Default, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Net {
    /// Bytes per second.
    pub down: f64,
    pub up: f64,
}

#[derive(Serialize, Default, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TempGroup {
    /// "CPU", "GPU", "SoC", "SSD" or "Battery".
    pub name: String,
    pub avg: f64,
    pub max: f64,
    pub sensors: usize,
}

#[derive(Serialize, Default, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Procs {
    pub by_cpu: Vec<Proc>,
    pub by_mem: Vec<Proc>,
    /// Processes that could be read (other users' processes cannot).
    pub count: usize,
}

#[derive(Serialize, Default, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Proc {
    pub pid: i32,
    pub name: String,
    /// Share of one core (can be over 100 for busy multi-threaded processes).
    pub cpu: f64,
    /// Physical footprint in bytes, like Activity Monitor's "Memory".
    pub mem: u64,
}

// ---------------------------------------------------------------- pure helpers

/// Which group an IOHID temperature sensor belongs to, from its product name.
/// `None`: not shown (calibration and board sensors that would only confuse).
pub fn sensor_group(name: &str) -> Option<&'static str> {
    let n = name.to_ascii_lowercase();
    Some(if n.contains("battery") || n.contains("gas gauge") {
        "Battery"
    } else if n.contains("nand") || n.contains("ssd") {
        "SSD"
    } else if n.starts_with("pacc") || n.starts_with("eacc") || n.contains("cpu") {
        "CPU"
    } else if n.starts_with("gpu") {
        "GPU"
    } else if n.contains("tdie") || n.starts_with("soc") || n.contains("soc die") {
        // "PMU tdie*": the chip's die sensors (M2 and later).
        "SoC"
    } else {
        return None;
    })
}

/// Which group an SMC temperature key belongs to ("Tp01" → CPU, "Tg0f" → GPU).
pub fn smc_group(key: &[u8; 4]) -> Option<&'static str> {
    match &key[..2] {
        b"Tp" | b"Te" => Some("CPU"),
        b"Tg" => Some("GPU"),
        _ => None,
    }
}

/// Average and maximum per group, in a fixed order. Readings outside a
/// plausible range (sensor not ready, bogus values) are dropped.
pub fn group_temps(readings: &[(&str, f64)]) -> Vec<TempGroup> {
    const ORDER: [&str; 5] = ["CPU", "GPU", "SoC", "SSD", "Battery"];
    let mut acc: HashMap<&str, (f64, f64, usize)> = HashMap::new();
    for &(group, t) in readings {
        if !t.is_finite() || t <= 5.0 || t >= 130.0 {
            continue;
        }
        let e = acc.entry(group).or_insert((0.0, f64::MIN, 0));
        e.0 += t;
        e.1 = e.1.max(t);
        e.2 += 1;
    }
    ORDER
        .iter()
        .filter_map(|g| {
            acc.get(g).map(|&(sum, max, n)| TempGroup {
                name: (*g).into(),
                avg: round1(sum / n as f64),
                max: round1(max),
                sensors: n,
            })
        })
        .collect()
}

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

/// CPU ticks of one core: user, system, idle, nice.
type Ticks = [u32; 4];

/// Busy % per core and in total (total, user, system), from two tick readings.
pub fn cpu_load(prev: &[Ticks], now: &[Ticks]) -> Option<Cpu> {
    if prev.len() != now.len() || now.is_empty() {
        return None;
    }
    let (mut tu, mut ts, mut tall) = (0u64, 0u64, 0u64);
    let mut cores = Vec::with_capacity(now.len());
    for (p, n) in prev.iter().zip(now) {
        let d: Vec<u64> = (0..4).map(|i| n[i].wrapping_sub(p[i]) as u64).collect();
        let all = d.iter().sum::<u64>();
        let busy = d[0] + d[1] + d[3];
        cores.push(if all == 0 {
            0.0
        } else {
            round1(busy as f64 * 100.0 / all as f64)
        });
        tu += d[0] + d[3];
        ts += d[1];
        tall += all;
    }
    let pct = |v: u64| {
        if tall == 0 {
            0.0
        } else {
            round1(v as f64 * 100.0 / tall as f64)
        }
    };
    Some(Cpu {
        total: pct(tu + ts),
        user: pct(tu),
        system: pct(ts),
        cores,
    })
}

/// Bytes per second between two counter readings (counters may reset).
pub fn rate(prev: u64, now: u64, secs: f64) -> f64 {
    if secs <= 0.0 || now < prev {
        0.0
    } else {
        ((now - prev) as f64 / secs).round()
    }
}

/// Activity Monitor's memory breakdown from page counts.
pub fn mem_breakdown(
    total: u64,
    page: u64,
    internal: u64,
    purgeable: u64,
    wired: u64,
    compressor: u64,
    external: u64,
) -> Mem {
    let app = internal.saturating_sub(purgeable) * page;
    let wired = wired * page;
    let compressed = compressor * page;
    Mem {
        total,
        used: (app + wired + compressed).min(total),
        app,
        wired,
        compressed,
        cached: (external + purgeable) * page,
        pressure: None,
        level: "normal".into(),
    }
}

/// Network interfaces whose traffic is counted: Ethernet / Wi-Fi (`en*`) and
/// cellular. Tunnels (VPN) would count the same bytes twice.
pub fn counted_interface(name: &str) -> bool {
    name.starts_with("en") || name.starts_with("pdp_ip")
}

/// The busiest processes by CPU and by memory.
pub fn top_procs(mut all: Vec<Proc>) -> Procs {
    let count = all.len();
    all.sort_by_key(|p| std::cmp::Reverse(p.mem));
    let by_mem = all.iter().take(TOP).cloned().collect();
    all.sort_by(|a, b| b.cpu.total_cmp(&a.cpu).then(b.mem.cmp(&a.mem)));
    let by_cpu = all.into_iter().take(TOP).collect();
    Procs {
        by_cpu,
        by_mem,
        count,
    }
}

// ---------------------------------------------------------------- state

#[derive(Default)]
pub struct Monitor(Mutex<Inner>);

#[derive(Default)]
struct Inner {
    info: Option<(String, u32, u32, u32)>,
    cpu: Option<(Instant, Vec<Ticks>)>,
    net: Option<(Instant, u64, u64)>,
    /// CPU time per pid (ns), for process CPU %.
    procs: Option<(Instant, HashMap<i32, u64>)>,
    temps: Option<(Instant, Vec<TempGroup>)>,
    sources: imp::Sources,
}

impl Monitor {
    pub fn sample(&self, with_procs: bool) -> Snapshot {
        let mut g = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let inner = &mut *g;
        let (chip, logical, perf, eff) = inner.info.get_or_insert_with(imp::cpu_info).clone();
        let now = Instant::now();
        let fresh = |t: Option<Instant>| t.is_some_and(|t| now.duration_since(t) < STALE);
        // Without a recent previous reading, take one now and measure briefly.
        if !fresh(inner.cpu.as_ref().map(|c| c.0))
            || !fresh(inner.net.as_ref().map(|c| c.0))
            || (with_procs && !fresh(inner.procs.as_ref().map(|c| c.0)))
        {
            inner.cpu = imp::cpu_ticks().map(|t| (Instant::now(), t));
            inner.net = imp::net_totals().map(|(r, t)| (Instant::now(), r, t));
            if with_procs {
                inner.procs = Some((
                    Instant::now(),
                    imp::proc_times().into_iter().map(|p| (p.0, p.2)).collect(),
                ));
            }
            std::thread::sleep(BASELINE);
        }

        let cpu = imp::cpu_ticks().and_then(|t| {
            let load = inner.cpu.as_ref().and_then(|(_, p)| cpu_load(p, &t));
            inner.cpu = Some((Instant::now(), t));
            load
        });
        let net = imp::net_totals().and_then(|(rx, tx)| {
            let at = Instant::now();
            let r = inner.net.as_ref().map(|&(t, prx, ptx)| {
                let secs = at.duration_since(t).as_secs_f64();
                Net {
                    down: rate(prx, rx, secs),
                    up: rate(ptx, tx, secs),
                }
            });
            inner.net = Some((at, rx, tx));
            r
        });
        let procs = if with_procs {
            let at = Instant::now();
            let list = imp::proc_times();
            let prev = inner.procs.take();
            let secs = prev
                .as_ref()
                .map(|(t, _)| at.duration_since(*t).as_secs_f64())
                .unwrap_or(0.0);
            let mut times = HashMap::with_capacity(list.len());
            let mut all = Vec::with_capacity(list.len());
            for (pid, mem, ns) in list {
                times.insert(pid, ns);
                let cpu = match prev.as_ref().and_then(|(_, m)| m.get(&pid)) {
                    Some(&p) if secs > 0.0 && ns >= p => {
                        round1((ns - p) as f64 / 1e9 / secs * 100.0)
                    }
                    _ => 0.0,
                };
                all.push(Proc {
                    pid,
                    name: String::new(),
                    cpu,
                    mem,
                });
            }
            inner.procs = Some((at, times));
            let mut top = top_procs(all);
            for p in top.by_cpu.iter_mut().chain(top.by_mem.iter_mut()) {
                p.name = imp::proc_name(p.pid);
            }
            Some(top)
        } else {
            inner.procs = None;
            None
        };
        let total = imp::mem_total();
        let (gpu, gpu_cores) = inner.sources.gpu();
        if inner
            .temps
            .as_ref()
            .is_none_or(|(t, _)| t.elapsed() >= TEMPS_EVERY)
        {
            inner.temps = Some((Instant::now(), group_temps(&inner.sources.temperatures())));
        }
        Snapshot {
            chip,
            logical_cores: logical,
            perf_cores: perf,
            eff_cores: eff,
            gpu_cores,
            cpu,
            mem: imp::memory(total),
            swap: imp::swap(),
            gpu,
            net,
            temps: inner
                .temps
                .as_ref()
                .map(|t| t.1.clone())
                .unwrap_or_default(),
            procs,
        }
    }
}

/// One sample. `procs`: also list the busiest processes (costs a little more).
#[tauri::command]
pub async fn sysmon_sample(app: AppHandle, procs: bool) -> Result<Snapshot, String> {
    tauri::async_runtime::spawn_blocking(move || app.state::<Monitor>().sample(procs))
        .await
        .map_err(|e| e.to_string())
}

// ---------------------------------------------------------------- macOS

#[cfg(target_os = "macos")]
mod imp {
    #![allow(non_upper_case_globals, non_snake_case)]
    use super::{mem_breakdown, Gpu, Mem, Swap, Ticks};
    use std::ffi::{c_char, c_void, CString};
    use std::mem::{size_of, zeroed};
    use std::ptr::{null, null_mut};
    use std::sync::OnceLock;

    type CFTypeRef = *const c_void;
    type KernReturn = i32;
    type MachPort = u32;

    #[repr(C)]
    struct Opaque {
        _p: [u8; 0],
    }

    #[repr(C)]
    #[derive(Default)]
    struct Timebase {
        numer: u32,
        denom: u32,
    }

    #[repr(C, align(8))]
    struct VmStatistics64 {
        free_count: u32,
        active_count: u32,
        inactive_count: u32,
        wire_count: u32,
        zero_fill_count: u64,
        reactivations: u64,
        pageins: u64,
        pageouts: u64,
        faults: u64,
        cow_faults: u64,
        lookups: u64,
        hits: u64,
        purges: u64,
        purgeable_count: u32,
        speculative_count: u32,
        decompressions: u64,
        compressions: u64,
        swapins: u64,
        swapouts: u64,
        compressor_page_count: u32,
        throttled_count: u32,
        external_page_count: u32,
        internal_page_count: u32,
        total_uncompressed_pages_in_compressor: u64,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct XswUsage {
        total: u64,
        avail: u64,
        used: u64,
        pagesize: u32,
        encrypted: u32,
    }

    const PROCESSOR_CPU_LOAD_INFO: i32 = 2;
    const HOST_VM_INFO64: i32 = 4;
    const CF_UTF8: u32 = 0x0800_0100;
    const CF_SINT32: isize = 3;
    const CF_SINT64: isize = 4;
    const CF_DOUBLE: isize = 13;
    const HID_TEMPERATURE: i64 = 15;

    extern "C" {
        static mach_task_self_: MachPort;
        static vm_page_size: usize;
        fn mach_host_self() -> MachPort;
        fn host_processor_info(
            host: MachPort,
            flavor: i32,
            count: *mut u32,
            info: *mut *mut i32,
            info_count: *mut u32,
        ) -> KernReturn;
        fn host_statistics64(
            host: MachPort,
            flavor: i32,
            info: *mut i32,
            count: *mut u32,
        ) -> KernReturn;
        fn vm_deallocate(task: MachPort, address: usize, size: usize) -> KernReturn;
        fn mach_timebase_info(info: *mut Timebase) -> KernReturn;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        static kCFTypeDictionaryKeyCallBacks: Opaque;
        static kCFTypeDictionaryValueCallBacks: Opaque;
        fn CFRelease(cf: CFTypeRef);
        fn CFGetTypeID(cf: CFTypeRef) -> usize;
        fn CFStringGetTypeID() -> usize;
        fn CFNumberGetTypeID() -> usize;
        fn CFDictionaryGetTypeID() -> usize;
        fn CFArrayGetTypeID() -> usize;
        fn CFStringCreateWithBytes(
            alloc: CFTypeRef,
            bytes: *const u8,
            len: isize,
            encoding: u32,
            external: u8,
        ) -> CFTypeRef;
        fn CFStringGetCString(s: CFTypeRef, buf: *mut c_char, size: isize, encoding: u32) -> u8;
        fn CFNumberCreate(alloc: CFTypeRef, kind: isize, value: *const c_void) -> CFTypeRef;
        fn CFNumberGetValue(n: CFTypeRef, kind: isize, value: *mut c_void) -> u8;
        fn CFDictionaryCreate(
            alloc: CFTypeRef,
            keys: *const CFTypeRef,
            values: *const CFTypeRef,
            count: isize,
            key_callbacks: *const Opaque,
            value_callbacks: *const Opaque,
        ) -> CFTypeRef;
        fn CFDictionaryGetValue(d: CFTypeRef, key: CFTypeRef) -> CFTypeRef;
        fn CFArrayGetCount(a: CFTypeRef) -> isize;
        fn CFArrayGetValueAtIndex(a: CFTypeRef, i: isize) -> CFTypeRef;
    }

    #[link(name = "IOKit", kind = "framework")]
    extern "C" {
        fn IOServiceMatching(name: *const c_char) -> CFTypeRef;
        fn IOServiceGetMatchingServices(
            main: MachPort,
            matching: CFTypeRef,
            it: *mut u32,
        ) -> KernReturn;
        fn IOIteratorNext(it: u32) -> u32;
        fn IOObjectRelease(o: u32) -> KernReturn;
        fn IORegistryEntryCreateCFProperty(
            entry: u32,
            key: CFTypeRef,
            alloc: CFTypeRef,
            options: u32,
        ) -> CFTypeRef;
        fn IOServiceGetMatchingService(main: MachPort, matching: CFTypeRef) -> u32;
        fn IOServiceOpen(service: u32, task: MachPort, kind: u32, connect: *mut u32) -> KernReturn;
        fn IOServiceClose(connect: u32) -> KernReturn;
        fn IOConnectCallStructMethod(
            connect: u32,
            selector: u32,
            input: *const c_void,
            input_size: usize,
            output: *mut c_void,
            output_size: *mut usize,
        ) -> KernReturn;
        fn IOHIDEventSystemClientCreate(alloc: CFTypeRef) -> CFTypeRef;
        fn IOHIDEventSystemClientSetMatching(client: CFTypeRef, matching: CFTypeRef) -> i32;
        fn IOHIDEventSystemClientCopyServices(client: CFTypeRef) -> CFTypeRef;
        fn IOHIDServiceClientCopyProperty(service: CFTypeRef, key: CFTypeRef) -> CFTypeRef;
        fn IOHIDServiceClientCopyEvent(
            service: CFTypeRef,
            kind: i64,
            options: i32,
            timestamp: i64,
        ) -> CFTypeRef;
        fn IOHIDEventGetFloatValue(event: CFTypeRef, field: u32) -> f64;
    }

    /// An owned Core Foundation object.
    struct Cf(CFTypeRef);
    impl Drop for Cf {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CFRelease(self.0) }
            }
        }
    }
    // The objects are only used under the monitor's mutex.
    unsafe impl Send for Cf {}

    fn cfstr(s: &str) -> Cf {
        Cf(unsafe { CFStringCreateWithBytes(null(), s.as_ptr(), s.len() as isize, CF_UTF8, 0) })
    }

    fn is(cf: CFTypeRef, type_id: usize) -> bool {
        !cf.is_null() && unsafe { CFGetTypeID(cf) } == type_id
    }

    fn cf_string(cf: CFTypeRef) -> Option<String> {
        if !is(cf, unsafe { CFStringGetTypeID() }) {
            return None;
        }
        let mut buf = [0 as c_char; 256];
        if unsafe { CFStringGetCString(cf, buf.as_mut_ptr(), buf.len() as isize, CF_UTF8) } == 0 {
            return None;
        }
        let s = unsafe { std::ffi::CStr::from_ptr(buf.as_ptr()) };
        Some(s.to_string_lossy().into_owned())
    }

    fn cf_f64(cf: CFTypeRef) -> Option<f64> {
        if !is(cf, unsafe { CFNumberGetTypeID() }) {
            return None;
        }
        let mut v = 0f64;
        unsafe { CFNumberGetValue(cf, CF_DOUBLE, (&mut v as *mut f64).cast()) };
        v.is_finite().then_some(v)
    }

    fn cf_i64(cf: CFTypeRef) -> Option<i64> {
        if !is(cf, unsafe { CFNumberGetTypeID() }) {
            return None;
        }
        let mut v = 0i64;
        unsafe { CFNumberGetValue(cf, CF_SINT64, (&mut v as *mut i64).cast()) };
        Some(v)
    }

    fn dict_get(d: CFTypeRef, key: &str) -> CFTypeRef {
        let k = cfstr(key);
        unsafe { CFDictionaryGetValue(d, k.0) }
    }

    fn sysctl<T: Copy>(name: &str) -> Option<T> {
        let c = CString::new(name).ok()?;
        let mut v: T = unsafe { zeroed() };
        let mut len = size_of::<T>();
        let r = unsafe {
            libc::sysctlbyname(
                c.as_ptr(),
                (&mut v as *mut T).cast(),
                &mut len,
                null_mut(),
                0,
            )
        };
        (r == 0 && len == size_of::<T>()).then_some(v)
    }

    fn sysctl_string(name: &str) -> Option<String> {
        let c = CString::new(name).ok()?;
        let mut buf = [0u8; 256];
        let mut len = buf.len();
        let r = unsafe {
            libc::sysctlbyname(c.as_ptr(), buf.as_mut_ptr().cast(), &mut len, null_mut(), 0)
        };
        if r != 0 {
            return None;
        }
        let s = String::from_utf8_lossy(&buf[..len]);
        Some(s.trim_end_matches('\0').trim().to_string())
    }

    fn host() -> MachPort {
        static HOST: OnceLock<MachPort> = OnceLock::new();
        *HOST.get_or_init(|| unsafe { mach_host_self() })
    }

    pub fn cpu_info() -> (String, u32, u32, u32) {
        let n = |k: &str| sysctl::<i32>(k).map(|v| v.max(0) as u32).unwrap_or(0);
        (
            sysctl_string("machdep.cpu.brand_string").unwrap_or_default(),
            n("hw.logicalcpu"),
            n("hw.perflevel0.logicalcpu"),
            n("hw.perflevel1.logicalcpu"),
        )
    }

    pub fn cpu_ticks() -> Option<Vec<Ticks>> {
        let (mut ncpu, mut info, mut count) = (0u32, null_mut::<i32>(), 0u32);
        let r = unsafe {
            host_processor_info(
                host(),
                PROCESSOR_CPU_LOAD_INFO,
                &mut ncpu,
                &mut info,
                &mut count,
            )
        };
        if r != 0 || info.is_null() {
            return None;
        }
        let words = unsafe { std::slice::from_raw_parts(info, count as usize) };
        let ticks = words
            .as_chunks::<4>()
            .0
            .iter()
            .take(ncpu as usize)
            .map(|c| [c[0] as u32, c[1] as u32, c[2] as u32, c[3] as u32])
            .collect();
        unsafe {
            vm_deallocate(
                mach_task_self_,
                info as usize,
                count as usize * size_of::<i32>(),
            );
        }
        Some(ticks)
    }

    pub fn mem_total() -> u64 {
        sysctl::<u64>("hw.memsize").unwrap_or(0)
    }

    pub fn memory(total: u64) -> Option<Mem> {
        let mut vm: VmStatistics64 = unsafe { zeroed() };
        let mut count = (size_of::<VmStatistics64>() / size_of::<i32>()) as u32;
        let r = unsafe {
            host_statistics64(
                host(),
                HOST_VM_INFO64,
                (&mut vm as *mut VmStatistics64).cast(),
                &mut count,
            )
        };
        if r != 0 || total == 0 {
            return None;
        }
        let page = unsafe { vm_page_size } as u64;
        let mut m = mem_breakdown(
            total,
            page,
            vm.internal_page_count as u64,
            vm.purgeable_count as u64,
            vm.wire_count as u64,
            vm.compressor_page_count as u64,
            vm.external_page_count as u64,
        );
        m.pressure = sysctl::<i32>("kern.memorystatus_level")
            .filter(|l| (0..=100).contains(l))
            .map(|l| (100 - l) as f64);
        m.level = match sysctl::<i32>("kern.memorystatus_vm_pressure_level") {
            Some(4) => "critical",
            Some(2) => "warn",
            _ => "normal",
        }
        .into();
        Some(m)
    }

    pub fn swap() -> Option<Swap> {
        let s = sysctl::<XswUsage>("vm.swapusage")?;
        Some(Swap {
            total: s.total,
            used: s.used,
        })
    }

    fn interface_name(index: u16) -> String {
        let mut buf = [0 as c_char; libc::IF_NAMESIZE];
        let p = unsafe { libc::if_indextoname(index as u32, buf.as_mut_ptr()) };
        if p.is_null() {
            return String::new();
        }
        unsafe { std::ffi::CStr::from_ptr(buf.as_ptr()) }
            .to_string_lossy()
            .into_owned()
    }

    /// Bytes received and sent since boot on counted interfaces (64-bit counters).
    pub fn net_totals() -> Option<(u64, u64)> {
        let mut mib = [libc::CTL_NET, libc::PF_ROUTE, 0, 0, libc::NET_RT_IFLIST2, 0];
        let mut len = 0usize;
        unsafe {
            if libc::sysctl(mib.as_mut_ptr(), 6, null_mut(), &mut len, null_mut(), 0) != 0 {
                return None;
            }
        }
        let mut buf = vec![0u8; len + 2048];
        len = buf.len();
        unsafe {
            if libc::sysctl(
                mib.as_mut_ptr(),
                6,
                buf.as_mut_ptr().cast(),
                &mut len,
                null_mut(),
                0,
            ) != 0
            {
                return None;
            }
        }
        buf.truncate(len);
        let (mut rx, mut tx) = (0u64, 0u64);
        let mut off = 0usize;
        while off + 4 <= buf.len() {
            let msglen = u16::from_ne_bytes([buf[off], buf[off + 1]]) as usize;
            if msglen == 0 {
                break;
            }
            if buf[off + 3] as i32 == libc::RTM_IFINFO2
                && off + size_of::<libc::if_msghdr2>() <= buf.len()
            {
                let m = unsafe {
                    std::ptr::read_unaligned(buf.as_ptr().add(off).cast::<libc::if_msghdr2>())
                };
                let (flags, index) = (m.ifm_flags, m.ifm_index);
                if flags & libc::IFF_LOOPBACK == 0
                    && super::counted_interface(&interface_name(index))
                {
                    let data = m.ifm_data;
                    rx = rx.wrapping_add(data.ifi_ibytes);
                    tx = tx.wrapping_add(data.ifi_obytes);
                }
            }
            off += msglen;
        }
        Some((rx, tx))
    }

    fn timebase() -> (u64, u64) {
        static TB: OnceLock<(u64, u64)> = OnceLock::new();
        *TB.get_or_init(|| {
            let mut tb = Timebase::default();
            unsafe { mach_timebase_info(&mut tb) };
            if tb.denom == 0 {
                (1, 1)
            } else {
                (tb.numer as u64, tb.denom as u64)
            }
        })
    }

    /// (pid, physical footprint, CPU time in ns) of every readable process.
    pub fn proc_times() -> Vec<(i32, u64, u64)> {
        let n = unsafe { libc::proc_listallpids(null_mut(), 0) };
        if n <= 0 {
            return vec![];
        }
        let mut pids = vec![0i32; n as usize + 64];
        let bytes = (pids.len() * size_of::<i32>()) as i32;
        let got = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), bytes) };
        pids.truncate(got.max(0) as usize);
        let (numer, denom) = timebase();
        pids.into_iter()
            .filter(|&p| p > 0)
            .filter_map(|pid| {
                let mut ri: libc::rusage_info_v2 = unsafe { zeroed() };
                let r = unsafe {
                    libc::proc_pid_rusage(
                        pid,
                        libc::RUSAGE_INFO_V2,
                        (&mut ri as *mut libc::rusage_info_v2).cast(),
                    )
                };
                if r != 0 {
                    return None;
                }
                let ticks = ri.ri_user_time.saturating_add(ri.ri_system_time) as u128;
                let ns = (ticks * numer as u128 / denom as u128) as u64;
                Some((pid, ri.ri_phys_footprint, ns))
            })
            .collect()
    }

    pub fn proc_name(pid: i32) -> String {
        let mut buf = [0u8; 256];
        let n = unsafe { libc::proc_name(pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
        let s = if n > 0 {
            String::from_utf8_lossy(&buf[..n as usize]).into_owned()
        } else {
            String::new()
        };
        let s: String = s.chars().filter(|c| !c.is_control()).collect();
        if s.trim().is_empty() {
            format!("pid {pid}")
        } else {
            s
        }
    }

    /// IOKit and IOHID handles, found once and kept.
    #[derive(Default)]
    pub struct Sources {
        gpu: Option<u32>,
        gpu_cores: Option<u32>,
        gpu_tried: bool,
        hid: Option<(Cf, Cf, Vec<Option<&'static str>>)>,
        hid_tried: bool,
        smc: Option<Smc>,
        smc_tried: bool,
    }

    impl Drop for Sources {
        fn drop(&mut self) {
            if let Some(e) = self.gpu.take() {
                unsafe { IOObjectRelease(e) };
            }
        }
    }

    fn perf_stats(entry: u32) -> Option<Gpu> {
        let key = cfstr("PerformanceStatistics");
        let d = Cf(unsafe { IORegistryEntryCreateCFProperty(entry, key.0, null(), 0) });
        if !is(d.0, unsafe { CFDictionaryGetTypeID() }) {
            return None;
        }
        let util = cf_f64(dict_get(d.0, "Device Utilization %"))?;
        let pct = |k: &str| cf_f64(dict_get(d.0, k)).map(|v| v.clamp(0.0, 100.0));
        Some(Gpu {
            util: util.clamp(0.0, 100.0),
            renderer: pct("Renderer Utilization %"),
            tiler: pct("Tiler Utilization %"),
            mem_used: cf_i64(dict_get(d.0, "In use system memory"))
                .filter(|&v| v >= 0)
                .map(|v| v as u64),
        })
    }

    impl Sources {
        fn find_gpu(&mut self) {
            self.gpu_tried = true;
            let mut it = 0u32;
            let matching = unsafe { IOServiceMatching(c"IOAccelerator".as_ptr()) };
            if matching.is_null()
                || unsafe { IOServiceGetMatchingServices(0, matching, &mut it) } != 0
            {
                return;
            }
            loop {
                let e = unsafe { IOIteratorNext(it) };
                if e == 0 {
                    break;
                }
                if self.gpu.is_none() && perf_stats(e).is_some() {
                    let key = cfstr("gpu-core-count");
                    let n = Cf(unsafe { IORegistryEntryCreateCFProperty(e, key.0, null(), 0) });
                    self.gpu_cores = cf_i64(n.0).filter(|&v| v > 0).map(|v| v as u32);
                    self.gpu = Some(e);
                } else {
                    unsafe { IOObjectRelease(e) };
                }
            }
            unsafe { IOObjectRelease(it) };
        }

        pub fn gpu(&mut self) -> (Option<Gpu>, Option<u32>) {
            if self.gpu.is_none() && !self.gpu_tried {
                self.find_gpu();
            }
            let Some(e) = self.gpu else {
                return (None, None);
            };
            let g = perf_stats(e);
            if g.is_none() {
                // The entry went away (should not happen); look again next time.
                unsafe { IOObjectRelease(e) };
                self.gpu = None;
                self.gpu_tried = false;
            }
            (g, self.gpu_cores)
        }

        fn open_hid(&mut self) {
            self.hid_tried = true;
            unsafe {
                let client = Cf(IOHIDEventSystemClientCreate(null()));
                if client.0.is_null() {
                    return;
                }
                let (page, usage) = (0xff00i32, 5i32);
                let k1 = cfstr("PrimaryUsagePage");
                let k2 = cfstr("PrimaryUsage");
                let v1 = Cf(CFNumberCreate(
                    null(),
                    CF_SINT32,
                    (&page as *const i32).cast(),
                ));
                let v2 = Cf(CFNumberCreate(
                    null(),
                    CF_SINT32,
                    (&usage as *const i32).cast(),
                ));
                let keys = [k1.0, k2.0];
                let vals = [v1.0, v2.0];
                let matching = Cf(CFDictionaryCreate(
                    null(),
                    keys.as_ptr(),
                    vals.as_ptr(),
                    2,
                    &raw const kCFTypeDictionaryKeyCallBacks,
                    &raw const kCFTypeDictionaryValueCallBacks,
                ));
                if matching.0.is_null() {
                    return;
                }
                IOHIDEventSystemClientSetMatching(client.0, matching.0);
                let services = Cf(IOHIDEventSystemClientCopyServices(client.0));
                if !is(services.0, CFArrayGetTypeID()) {
                    return;
                }
                let product = cfstr("Product");
                let names = (0..CFArrayGetCount(services.0))
                    .map(|i| {
                        let s = CFArrayGetValueAtIndex(services.0, i);
                        let p = Cf(IOHIDServiceClientCopyProperty(s, product.0));
                        cf_string(p.0).and_then(|n| super::sensor_group(&n))
                    })
                    .collect();
                self.hid = Some((client, services, names));
            }
        }

        /// (group, °C) of every temperature sensor that answers. CPU and GPU
        /// come from the SMC when it has them (M2 and later have no IOHID
        /// sensors for them); the rest from IOHID.
        pub fn temperatures(&mut self) -> Vec<(&'static str, f64)> {
            if self.smc.is_none() && !self.smc_tried {
                self.smc_tried = true;
                self.smc = Smc::open();
            }
            if self.hid.is_none() && !self.hid_tried {
                self.open_hid();
            }
            let mut out = self.smc.as_ref().map(Smc::temperatures).unwrap_or_default();
            let from_smc: Vec<&str> = out.iter().map(|r| r.0).collect();
            let Some((_, services, groups)) = &self.hid else {
                return out;
            };
            for (i, group) in groups.iter().enumerate() {
                let Some(group) = *group else { continue };
                if from_smc.contains(&group) {
                    continue;
                }
                unsafe {
                    let s = CFArrayGetValueAtIndex(services.0, i as isize);
                    let ev = Cf(IOHIDServiceClientCopyEvent(s, HID_TEMPERATURE, 0, 0));
                    if ev.0.is_null() {
                        continue;
                    }
                    let t = IOHIDEventGetFloatValue(ev.0, (HID_TEMPERATURE as u32) << 16);
                    out.push((group, t));
                }
            }
            out
        }
    }

    // ------------------------------------------------------------ SMC

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct SmcVers {
        major: u8,
        minor: u8,
        build: u8,
        reserved: u8,
        release: u16,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct SmcLimits {
        version: u16,
        length: u16,
        cpu: u32,
        gpu: u32,
        mem: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct SmcKeyInfo {
        size: u32,
        kind: u32,
        attributes: u8,
    }

    /// The AppleSMC user client's in/out struct (SMCKeyData_t).
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct SmcKeyData {
        key: u32,
        vers: SmcVers,
        limits: SmcLimits,
        info: SmcKeyInfo,
        result: u8,
        status: u8,
        data8: u8,
        data32: u32,
        bytes: [u8; 32],
    }
    const _: () = assert!(size_of::<SmcKeyData>() == 80);

    const SMC_HANDLE_EVENT: u32 = 2;
    const SMC_READ: u8 = 5;
    const SMC_KEY_AT: u8 = 8;
    const SMC_KEY_INFO: u8 = 9;
    const FLT: u32 = u32::from_be_bytes(*b"flt ");

    /// A read-only connection to the System Management Controller, with the
    /// temperature keys found once.
    struct Smc {
        conn: u32,
        keys: Vec<(u32, SmcKeyInfo, &'static str)>,
    }

    impl Drop for Smc {
        fn drop(&mut self) {
            unsafe { IOServiceClose(self.conn) };
        }
    }

    impl Smc {
        fn open() -> Option<Smc> {
            let conn = unsafe {
                let svc = IOServiceGetMatchingService(0, IOServiceMatching(c"AppleSMC".as_ptr()));
                if svc == 0 {
                    return None;
                }
                let mut conn = 0u32;
                let r = IOServiceOpen(svc, mach_task_self_, 0, &mut conn);
                IOObjectRelease(svc);
                if r != 0 {
                    return None;
                }
                conn
            };
            let mut smc = Smc { conn, keys: vec![] };
            let count_key = u32::from_be_bytes(*b"#KEY");
            let count = smc
                .info(count_key)
                .and_then(|i| smc.read(count_key, i))
                .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
                .unwrap_or(0)
                .min(10_000);
            for i in 0..count {
                let Some(key) = smc.key_at(i) else { continue };
                let Some(group) = super::smc_group(&key.to_be_bytes()) else {
                    continue;
                };
                if let Some(info) = smc.info(key).filter(|i| i.kind == FLT && i.size == 4) {
                    smc.keys.push((key, info, group));
                }
            }
            (!smc.keys.is_empty()).then_some(smc)
        }

        fn call(&self, input: &SmcKeyData) -> Option<SmcKeyData> {
            let mut out = SmcKeyData::default();
            let mut size = size_of::<SmcKeyData>();
            let r = unsafe {
                IOConnectCallStructMethod(
                    self.conn,
                    SMC_HANDLE_EVENT,
                    (input as *const SmcKeyData).cast(),
                    size_of::<SmcKeyData>(),
                    (&mut out as *mut SmcKeyData).cast(),
                    &mut size,
                )
            };
            (r == 0 && out.result == 0).then_some(out)
        }

        fn info(&self, key: u32) -> Option<SmcKeyInfo> {
            let input = SmcKeyData {
                key,
                data8: SMC_KEY_INFO,
                ..Default::default()
            };
            self.call(&input).map(|o| o.info)
        }

        fn read(&self, key: u32, info: SmcKeyInfo) -> Option<[u8; 32]> {
            let input = SmcKeyData {
                key,
                info,
                data8: SMC_READ,
                ..Default::default()
            };
            self.call(&input).map(|o| o.bytes)
        }

        fn key_at(&self, index: u32) -> Option<u32> {
            let input = SmcKeyData {
                data8: SMC_KEY_AT,
                data32: index,
                ..Default::default()
            };
            self.call(&input).map(|o| o.key)
        }

        fn temperatures(&self) -> Vec<(&'static str, f64)> {
            self.keys
                .iter()
                .filter_map(|&(key, info, group)| {
                    let b = self.read(key, info)?;
                    Some((group, f32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f64))
                })
                .collect()
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod imp {
    use super::{Gpu, Mem, Swap, Ticks};
    pub fn cpu_info() -> (String, u32, u32, u32) {
        (String::new(), 0, 0, 0)
    }
    pub fn cpu_ticks() -> Option<Vec<Ticks>> {
        None
    }
    pub fn mem_total() -> u64 {
        0
    }
    pub fn memory(_: u64) -> Option<Mem> {
        None
    }
    pub fn swap() -> Option<Swap> {
        None
    }
    pub fn net_totals() -> Option<(u64, u64)> {
        None
    }
    pub fn proc_times() -> Vec<(i32, u64, u64)> {
        vec![]
    }
    pub fn proc_name(pid: i32) -> String {
        format!("pid {pid}")
    }
    #[derive(Default)]
    pub struct Sources;
    impl Sources {
        pub fn gpu(&mut self) -> (Option<Gpu>, Option<u32>) {
            (None, None)
        }
        pub fn temperatures(&mut self) -> Vec<(&'static str, f64)> {
            vec![]
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_sensors_by_name() {
        assert_eq!(sensor_group("pACC MTR Temp Sensor3"), Some("CPU"));
        assert_eq!(sensor_group("eACC MTR Temp Sensor0"), Some("CPU"));
        assert_eq!(sensor_group("GPU MTR Temp Sensor1"), Some("GPU"));
        assert_eq!(sensor_group("NAND CH0 temp"), Some("SSD"));
        assert_eq!(sensor_group("gas gauge battery"), Some("Battery"));
        assert_eq!(sensor_group("SOC MTR Temp Sensor0"), Some("SoC"));
        assert_eq!(sensor_group("PMU tdie1"), Some("SoC"));
        assert_eq!(sensor_group("PMU tdev3"), None);
        assert_eq!(sensor_group("PMU tcal"), None);
        assert_eq!(smc_group(b"Tp0a"), Some("CPU"));
        assert_eq!(smc_group(b"Te05"), Some("CPU"));
        assert_eq!(smc_group(b"Tg0f"), Some("GPU"));
        assert_eq!(smc_group(b"TB0T"), None);
    }

    #[test]
    fn averages_and_drops_bad_readings() {
        let r = [
            ("CPU", 50.0),
            ("CPU", 60.0),
            ("GPU", -100.0),
            ("GPU", f64::NAN),
            ("Battery", 30.04),
        ];
        let g = group_temps(&r);
        assert_eq!(g.len(), 2);
        assert_eq!(
            (g[0].name.as_str(), g[0].avg, g[0].max, g[0].sensors),
            ("CPU", 55.0, 60.0, 2)
        );
        assert_eq!((g[1].name.as_str(), g[1].avg), ("Battery", 30.0));
    }

    #[test]
    fn cpu_load_from_ticks() {
        let prev = vec![[100, 50, 850, 0], [0, 0, 0, 0]];
        let now = vec![[150, 100, 950, 0], [u32::MAX, 0, 0, 0]];
        // Core 0: 50 user + 50 system of 200 → 50 %. Core 1: counter wrapped, all idle-less → 100 %.
        let c = cpu_load(&prev, &now).unwrap();
        assert_eq!(c.cores[0], 50.0);
        assert_eq!(c.cores[1], 100.0);
        assert!(cpu_load(&prev, &now[..1]).is_none());
    }

    #[test]
    fn rates_and_memory() {
        assert_eq!(rate(1000, 3000, 2.0), 1000.0);
        assert_eq!(rate(3000, 1000, 2.0), 0.0);
        let m = mem_breakdown(100 * 16384, 16384, 30, 5, 10, 4, 20);
        assert_eq!(m.app, 25 * 16384);
        assert_eq!(m.used, 39 * 16384);
        assert_eq!(m.cached, 25 * 16384);
        assert!(
            counted_interface("en0") && !counted_interface("utun3") && !counted_interface("lo0")
        );
    }

    #[test]
    fn top_processes_sorted() {
        let p = |pid, cpu, mem| Proc {
            pid,
            name: String::new(),
            cpu,
            mem,
        };
        let t = top_procs((0..20).map(|i| p(i, i as f64, 100 - i as u64)).collect());
        assert_eq!(t.count, 20);
        assert_eq!(t.by_cpu.len(), TOP);
        assert_eq!(t.by_cpu[0].pid, 19);
        assert_eq!(t.by_mem[0].pid, 0);
    }

    /// Prints real readings of this Mac: cargo test sysmon_live -- --ignored --nocapture
    #[test]
    #[ignore]
    fn sysmon_live() {
        let m = Monitor::default();
        let s = m.sample(true);
        let s2 = {
            std::thread::sleep(Duration::from_millis(1000));
            m.sample(true)
        };
        let mut s2 = s2;
        if let Some(p) = &mut s2.procs {
            // Show only numbers here; names stay on this machine.
            for x in p.by_cpu.iter_mut().chain(p.by_mem.iter_mut()) {
                x.name = "…".into();
            }
        }
        println!("first: cpu {:?}", s.cpu.map(|c| c.total));
        println!("{s2:#?}");
        #[cfg(target_os = "macos")]
        {
            let t = Instant::now();
            let mut src = imp::Sources::default();
            let r = src.temperatures();
            println!("first temperature read (finds sensors): {:?}", t.elapsed());
            let t = Instant::now();
            let r2 = src.temperatures();
            println!(
                "next read: {:?}, {} readings ({} first)",
                t.elapsed(),
                r2.len(),
                r.len()
            );
            println!("{:#?}", group_temps(&r2));
        }
    }
}
