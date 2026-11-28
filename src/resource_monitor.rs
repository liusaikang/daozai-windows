use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Options {
    pub show_on_island: bool,
    pub hover_expand: bool,
    pub cpu: bool,
    pub memory: bool,
    pub gpu: bool,
    pub memory_alert: bool,
    pub memory_threshold: u8,
    pub memory_seconds: u16,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            show_on_island: true,
            hover_expand: false,
            cpu: true,
            memory: true,
            gpu: true,
            memory_alert: true,
            memory_threshold: 85,
            memory_seconds: 30,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Memory {
    pub percent: f32,
    pub used_bytes: u64,
    pub total_bytes: u64,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Snapshot {
    pub cpu: Option<f32>,
    pub memory: Option<Memory>,
    pub gpu: Option<f32>,
    pub memory_warning: bool,
}

#[derive(Default)]
pub(crate) struct Monitor {
    snapshot: Snapshot,
    #[cfg(windows)]
    sampler: platform::Sampler,
}

impl Monitor {
    pub fn update(&mut self, now: f64, active: bool, options: Options) {
        #[cfg(windows)]
        self.sampler.update(now, active, options, &mut self.snapshot);
        #[cfg(not(windows))]
        let _ = (now, active, options);
    }

    pub fn snapshot(&self) -> Snapshot {
        self.snapshot
    }

    pub fn next_update_in(&self, now: f64) -> Option<Duration> {
        #[cfg(windows)]
        return self.sampler.next_update_in(now);
        #[cfg(not(windows))]
        {
            let _ = now;
            None
        }
    }
}

#[cfg(any(windows, test))]
const CPU_MEMORY_INTERVAL: f64 = 5.0;
#[cfg(any(windows, test))]
const GPU_INTERVAL: f64 = 10.0;

#[cfg(any(windows, test))]
#[derive(Default)]
struct SampleClock {
    next: Option<f64>,
}

#[cfg(any(windows, test))]
impl SampleClock {
    fn due(&mut self, now: f64, interval: f64) -> bool {
        if self.next.is_some_and(|next| now < next) {
            return false;
        }
        self.next = Some(now + interval);
        true
    }

    #[cfg(windows)]
    fn delay(&self, now: f64) -> Option<Duration> {
        self.next.map(|next| Duration::from_secs_f64((next - now).max(0.0)))
    }
}

#[cfg(any(windows, test))]
#[derive(Clone, Copy)]
struct CpuTimes {
    idle: u64,
    kernel: u64,
    user: u64,
}

#[cfg(any(windows, test))]
impl CpuTimes {
    fn percent_since(self, previous: Self) -> Option<f32> {
        let idle = self.idle.checked_sub(previous.idle)?;
        let kernel = self.kernel.checked_sub(previous.kernel)?;
        let user = self.user.checked_sub(previous.user)?;
        let total = kernel.checked_add(user)?;
        let busy = total.checked_sub(idle)?;
        (total > 0).then(|| (100.0 * busy as f64 / total as f64) as f32)
    }
}

#[cfg(any(windows, test))]
#[derive(Default)]
struct MemoryAlert {
    settings: Option<(u8, u16)>,
    condition_since: Option<f64>,
    last_sample: Option<f64>,
    warning: bool,
}

#[cfg(any(windows, test))]
impl MemoryAlert {
    fn configure(&mut self, settings: Option<(u8, u16)>) {
        if self.settings != settings {
            *self = Self { settings, ..Self::default() };
        }
    }

    fn observe(&mut self, now: f64, percent: Option<f32>) {
        let (Some((threshold, seconds)), Some(percent)) = (self.settings, percent) else {
            self.condition_since = None;
            self.last_sample = None;
            return;
        };
        if self.last_sample.replace(now).is_some_and(|last| now - last >= 2.0 * CPU_MEMORY_INTERVAL) {
            self.condition_since = None;
        }
        let (condition, duration) = if self.warning {
            (percent < f32::from(threshold.saturating_sub(5)), 10.0)
        } else {
            (percent >= f32::from(threshold), f64::from(seconds))
        };
        if !condition {
            self.condition_since = None;
        } else if now - *self.condition_since.get_or_insert(now) >= duration {
            self.warning = !self.warning;
            self.condition_since = None;
        }
    }
}

#[cfg(any(windows, test))]
#[derive(Default)]
struct GpuEngines(std::collections::HashMap<GpuEngine, f64>);

#[cfg(any(windows, test))]
#[derive(Eq, Hash, PartialEq)]
struct GpuEngine {
    luid_high: u32,
    luid_low: u32,
    physical_adapter: u32,
    engine: u32,
}

#[cfg(any(windows, test))]
impl GpuEngine {
    fn from_name(name: &[u16]) -> Option<Self> {
        fn label(units: &[u16], ascii: &str) -> bool {
            units.iter().copied().eq(ascii.encode_utf16())
        }

        fn number(units: &[u16], radix: u32) -> Option<u32> {
            let units = if radix == 16 {
                units.strip_prefix(&[u16::from(b'0'), u16::from(b'x')])?
            } else {
                units
            };
            if units.is_empty() {
                return None;
            }
            units.iter().try_fold(0u32, |value, &unit| {
                let digit = char::from_u32(u32::from(unit))?.to_digit(radix)?;
                value.checked_mul(radix)?.checked_add(digit)
            })
        }

        // Windows reports a row per process and hardware engine. Key only by the
        // adapter LUID, physical adapter index and engine index.
        let mut fields = name.split(|&unit| unit == u16::from(b'_'));
        if !label(fields.next()?, "pid") {
            return None;
        }
        fields.next()?;
        if !label(fields.next()?, "luid") {
            return None;
        }
        let luid_high = number(fields.next()?, 16)?;
        let luid_low = number(fields.next()?, 16)?;
        if !label(fields.next()?, "phys") {
            return None;
        }
        let physical_adapter = number(fields.next()?, 10)?;
        if !label(fields.next()?, "eng") {
            return None;
        }
        let engine = number(fields.next()?, 10)?;
        Some(Self { luid_high, luid_low, physical_adapter, engine })
    }
}

#[cfg(any(windows, test))]
impl GpuEngines {
    fn record(&mut self, name: &[u16], usage: f64) {
        if usage.is_finite() && usage >= 0.0 {
            if let Some(engine) = GpuEngine::from_name(name) {
                *self.0.entry(engine).or_default() += usage;
            }
        }
    }

    fn busiest_percent(&self) -> Option<f32> {
        self.0.values().copied().reduce(f64::max).map(|value| value.min(100.0) as f32)
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    use std::mem::{size_of, MaybeUninit};
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender, TryRecvError},
        Arc,
    };
    use std::thread::{self, JoinHandle};
    use windows::core::{w, PCWSTR};
    use windows::Win32::{
        Foundation::FILETIME,
        System::{
            Performance::{
                PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData,
                PdhGetFormattedCounterArrayW, PdhOpenQueryW, PDH_CSTATUS_NEW_DATA,
                PDH_CSTATUS_VALID_DATA, PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_MORE_DATA,
            },
            SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX},
            Threading::GetSystemTimes,
        },
    };

    #[derive(Default)]
    pub(super) struct Sampler {
        cpu_clock: SampleClock,
        memory_clock: SampleClock,
        cpu_times: Option<CpuTimes>,
        memory_alert: MemoryAlert,
        gpu: GpuSampler,
    }

    impl Sampler {
        pub fn update(&mut self, now: f64, active: bool, options: Options, snapshot: &mut Snapshot) {
            if !active || !options.cpu {
                self.cpu_clock = SampleClock::default();
                self.cpu_times = None;
                snapshot.cpu = None;
            } else if self.cpu_clock.due(now, CPU_MEMORY_INTERVAL) {
                let previous = self.cpu_times;
                self.cpu_times = read_cpu_times();
                snapshot.cpu = self.cpu_times
                    .zip(previous)
                    .and_then(|(new, old)| new.percent_since(old));
            }

            let memory_enabled = active && options.memory;
            self.memory_alert.configure((memory_enabled && options.memory_alert)
                .then_some((options.memory_threshold, options.memory_seconds)));
            if !memory_enabled {
                self.memory_clock = SampleClock::default();
                snapshot.memory = None;
            } else if self.memory_clock.due(now, CPU_MEMORY_INTERVAL) {
                snapshot.memory = read_memory();
                self.memory_alert.observe(now, snapshot.memory.map(|memory| memory.percent));
            }
            snapshot.memory_warning = snapshot.memory.is_some() && self.memory_alert.warning;

            self.gpu.update(now, active && options.gpu, &mut snapshot.gpu);
        }

        pub fn next_update_in(&self, now: f64) -> Option<Duration> {
            [self.cpu_clock.delay(now), self.memory_clock.delay(now), self.gpu.delay(now)]
                .into_iter().flatten().min()
        }
    }

    fn read_cpu_times() -> Option<CpuTimes> {
        fn ticks(time: FILETIME) -> u64 {
            (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime)
        }

        let mut idle = FILETIME::default();
        let mut kernel = FILETIME::default();
        let mut user = FILETIME::default();
        // GetSystemTimes writes three FILETIME values to these local variables.
        unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)) }.ok()?;
        Some(CpuTimes { idle: ticks(idle), kernel: ticks(kernel), user: ticks(user) })
    }

    fn read_memory() -> Option<Memory> {
        let mut stats = MEMORYSTATUSEX {
            dwLength: size_of::<MEMORYSTATUSEX>() as u32,
            ..MEMORYSTATUSEX::default()
        };
        // GlobalMemoryStatusEx requires dwLength to equal the struct size.
        unsafe { GlobalMemoryStatusEx(&mut stats) }.ok()?;
        let total_bytes = stats.ullTotalPhys;
        let used_bytes = total_bytes.checked_sub(stats.ullAvailPhys)?;
        (total_bytes > 0).then(|| Memory {
            percent: (100.0 * used_bytes as f64 / total_bytes as f64) as f32,
            used_bytes,
            total_bytes,
        })
    }

    #[derive(Default)]
    struct GpuSampler {
        enabled: bool,
        clock: SampleClock,
        worker: Option<GpuWorker>,
        pending_since: Option<f64>,
    }

    impl GpuSampler {
        fn update(&mut self, now: f64, enabled: bool, value: &mut Option<f32>) {
            self.enabled = enabled;
            if self.worker.as_ref().is_some_and(|worker| worker.thread.is_finished()) {
                self.worker = None;
                self.pending_since = None;
                *value = None;
            }
            if !enabled {
                if let Some(worker) = &mut self.worker {
                    worker.stop();
                }
                self.clock = SampleClock::default();
                self.pending_since = None;
                *value = None;
                return;
            }

            if let Some(worker) = &self.worker {
                if worker.requests.is_none() {
                    // Wait for the previous thread to release its PDH query.
                    return;
                }
                if self.pending_since.is_some() {
                    match worker.results.try_recv() {
                        Ok(result) => *value = result,
                        Err(TryRecvError::Empty) => return,
                        Err(TryRecvError::Disconnected) => *value = None,
                    }
                    self.pending_since = None;
                }
            }

            if self.clock.due(now, GPU_INTERVAL) {
                if self.worker.is_none() {
                    self.worker = GpuWorker::start();
                }
                self.pending_since = self.worker
                    .as_ref()
                    .and_then(|worker| worker.requests.as_ref())
                    .is_some_and(|requests| requests.try_send(()).is_ok())
                    .then_some(now);
            }
        }

        fn delay(&self, now: f64) -> Option<Duration> {
            if !self.enabled {
                return None;
            }
            if let Some(since) = self.pending_since {
                return Some(if now - since < 1.0 {
                    Duration::from_millis(250)
                } else {
                    Duration::from_secs(2)
                });
            }
            if self.worker.as_ref().is_some_and(|worker| worker.requests.is_none()) {
                return Some(Duration::from_secs(1));
            }
            self.clock.delay(now)
        }
    }

    struct GpuWorker {
        requests: Option<SyncSender<()>>,
        results: Receiver<Option<f32>>,
        cancelled: Arc<AtomicBool>,
        thread: JoinHandle<()>,
    }

    impl GpuWorker {
        fn start() -> Option<Self> {
            let (requests, remaining_requests) = mpsc::sync_channel(1);
            let (responses, results) = mpsc::sync_channel(1);
            let cancelled = Arc::new(AtomicBool::new(false));
            let stop = Arc::clone(&cancelled);
            let thread = thread::Builder::new()
                .name("daozai-gpu-usage".into())
                .spawn(move || {
                    let mut query = None;
                    while remaining_requests.recv().is_ok() && !stop.load(Ordering::Acquire) {
                        if query.is_none() {
                            query = GpuQuery::open();
                            if stop.load(Ordering::Acquire) {
                                break;
                            }
                        }
                        let result = query.as_mut().and_then(GpuQuery::sample);
                        if responses.try_send(result).is_err() {
                            break;
                        }
                    }
                })
                .ok()?;
            Some(Self {
                requests: Some(requests),
                results,
                cancelled,
                thread,
            })
        }

        fn stop(&mut self) {
            if self.requests.is_some() {
                self.cancelled.store(true, Ordering::Release);
                self.requests = None;
            }
        }
    }

    impl Drop for GpuWorker {
        fn drop(&mut self) {
            self.stop();
        }
    }

    struct GpuQuery {
        query: isize,
        counter: isize,
        primed: bool,
        buffer: Vec<MaybeUninit<PDH_FMT_COUNTERVALUE_ITEM_W>>,
        engines: GpuEngines,
    }

    impl GpuQuery {
        fn open() -> Option<Self> {
            let mut handle = 0;
            // A null source opens a live PDH query on this machine.
            if unsafe { PdhOpenQueryW(PCWSTR::null(), 0, &mut handle) } != 0 {
                return None;
            }
            let mut query = Self {
                query: handle,
                counter: 0,
                primed: false,
                buffer: Vec::new(),
                engines: GpuEngines::default(),
            };
            // English counter names work on localized Windows installations.
            let status = unsafe {
                PdhAddEnglishCounterW(
                    query.query,
                    w!("\\GPU Engine(*)\\Utilization Percentage"),
                    0,
                    &mut query.counter,
                )
            };
            (status == 0).then_some(query)
        }

        fn sample(&mut self) -> Option<f32> {
            // PDH requires two successful collections before calculating a rate.
            if unsafe { PdhCollectQueryData(self.query) } != 0 {
                self.primed = false;
                return None;
            }
            if !std::mem::replace(&mut self.primed, true) {
                return None;
            }

            let mut count = 0;
            let mut status = if self.buffer.is_empty() {
                PDH_MORE_DATA
            } else {
                self.read_array(&mut count)
            };
            if status == PDH_MORE_DATA {
                let mut required = 0;
                // With a null buffer PDH supplies the current required byte count.
                let size_status = unsafe {
                    PdhGetFormattedCounterArrayW(
                        self.counter, PDH_FMT_DOUBLE, &mut required, &mut count, None,
                    )
                };
                if size_status != PDH_MORE_DATA || required == 0 {
                    return None;
                }
                let items = (required as usize).div_ceil(size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>());
                self.buffer.try_reserve(items.saturating_sub(self.buffer.len())).ok()?;
                self.buffer.resize_with(items, MaybeUninit::uninit);
                status = self.read_array(&mut count);
            }
            if status != 0 || count as usize > self.buffer.len() {
                return None;
            }

            self.engines.0.clear();
            for item in &self.buffer[..count as usize] {
                // Successful formatting initializes count records, including their name pointers.
                let item = unsafe { item.assume_init_ref() };
                let valid = matches!(
                    item.FmtValue.CStatus,
                    PDH_CSTATUS_VALID_DATA | PDH_CSTATUS_NEW_DATA
                );
                if valid && !item.szName.is_null() {
                    // PDH writes a null-terminated name and the requested double into the buffer.
                    let name = unsafe { item.szName.as_wide() };
                    let value = unsafe { item.FmtValue.Anonymous.doubleValue };
                    self.engines.record(name, value);
                }
            }
            self.engines.busiest_percent()
        }

        fn read_array(&mut self, count: &mut u32) -> u32 {
            let mut bytes = (self.buffer.len() * size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>())
                .min(u32::MAX as usize) as u32;
            let buffer = self.buffer.as_mut_ptr().cast();
            // The array is aligned for PDH records, and bytes bounds the writable region.
            unsafe {
                PdhGetFormattedCounterArrayW(self.counter, PDH_FMT_DOUBLE, &mut bytes, count, Some(buffer))
            }
        }
    }

    impl Drop for GpuQuery {
        fn drop(&mut self) {
            // Closing the query also releases its counter handle.
            unsafe { PdhCloseQuery(self.query) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn disabling_with_default_options_clears_the_snapshot_and_stops_scheduling() {
        let mut monitor = Monitor::default();
        let options = Options::default();
        monitor.update(0.0, true, options);
        assert!(monitor.snapshot().memory.is_some());
        assert!(monitor.next_update_in(0.0).is_some());

        monitor.update(0.1, false, options);
        let snapshot = monitor.snapshot();
        assert!(snapshot.cpu.is_none());
        assert!(snapshot.memory.is_none());
        assert!(snapshot.gpu.is_none());
        assert!(!snapshot.memory_warning);
        assert_eq!(monitor.next_update_in(0.1), None);
    }

    #[test]
    fn samples_at_its_own_interval_and_restarts_after_reset() {
        let mut cpu = SampleClock::default();
        let mut gpu = SampleClock::default();
        assert!(cpu.due(4.0, CPU_MEMORY_INTERVAL));
        assert!(gpu.due(4.0, GPU_INTERVAL));
        assert!(!cpu.due(8.99, CPU_MEMORY_INTERVAL));
        assert!(cpu.due(9.0, CPU_MEMORY_INTERVAL));
        assert!(!gpu.due(9.0, GPU_INTERVAL));
        assert!(!gpu.due(13.99, GPU_INTERVAL));
        assert!(gpu.due(14.0, GPU_INTERVAL));
        gpu = SampleClock::default();
        assert!(gpu.due(14.1, GPU_INTERVAL));
    }

    #[test]
    fn cpu_uses_deltas_without_counting_idle_as_busy() {
        let first = CpuTimes { idle: 100, kernel: 200, user: 300 };
        let second = CpuTimes { idle: 160, kernel: 280, user: 320 };
        assert_eq!(second.percent_since(first), Some(40.0));
        assert_eq!(second.percent_since(second), None);
        assert_eq!(first.percent_since(second), None);
    }

    #[test]
    fn warning_requires_sustained_pressure_and_has_a_recovery_band() {
        let mut alert = MemoryAlert::default();
        alert.configure(Some((85, 30)));
        for sample in 0..6 {
            alert.observe(f64::from(sample) * 5.0, Some(85.0));
            assert!(!alert.warning);
        }
        alert.observe(30.0, Some(85.0));
        assert!(alert.warning);
        alert.observe(35.0, Some(79.0));
        alert.observe(40.0, Some(80.0));
        alert.observe(45.0, Some(79.0));
        alert.observe(50.0, Some(79.0));
        assert!(alert.warning);
        alert.observe(55.0, Some(79.0));
        assert!(!alert.warning);
    }

    #[test]
    fn missing_readings_and_sampling_gaps_interrupt_the_warning_timer() {
        let mut alert = MemoryAlert::default();
        alert.configure(Some((85, 5)));
        alert.observe(0.0, Some(90.0));
        alert.observe(5.0, None);
        alert.observe(10.0, Some(90.0));
        assert!(!alert.warning);
        alert.observe(30.0, Some(90.0));
        assert!(!alert.warning);
        alert.observe(35.0, Some(90.0));
        assert!(alert.warning);
        alert.configure(None);
        assert!(!alert.warning);
    }

    fn engine(map: &mut GpuEngines, name: &str, usage: f64) {
        let name: Vec<_> = name.encode_utf16().collect();
        map.record(&name, usage);
    }

    #[test]
    fn gpu_uses_the_busiest_physical_engine_across_adapters() {
        let mut map = GpuEngines::default();
        engine(&mut map, "pid_1_luid_0x00000000_0x00011a53_phys_0_eng_0_engtype_3D", 20.0);
        engine(&mut map, "pid_2_luid_0x00000000_0x00011a53_phys_0_eng_0_engtype_3D#1", 37.0);
        engine(&mut map, "pid_3_luid_0x00000000_0x00011a53_phys_0_eng_2_engtype_Copy", 40.0);
        engine(&mut map, "pid_4_luid_0x00000000_0x00011a54_phys_0_eng_0_engtype_3D", 33.0);
        engine(&mut map, "pid_5_luid_0x00000000_0x00011a53_phys_1_eng_0_engtype_3D", 31.0);
        assert_eq!(map.busiest_percent(), Some(57.0));
        engine(&mut map, "pid_6_luid_0x00000000_0x00011a54_phys_0_eng_0_engtype_3D", 75.0);
        assert_eq!(map.busiest_percent(), Some(100.0));
    }

    #[test]
    fn gpu_distinguishes_zero_from_unavailable() {
        let mut map = GpuEngines::default();
        let name = "pid_1_luid_0x00000000_0x00011a53_phys_0_eng_0_engtype_3D";
        engine(&mut map, "unrecognized-instance", 20.0);
        engine(&mut map, name, f64::NAN);
        engine(&mut map, name, -1.0);
        assert_eq!(map.busiest_percent(), None);
        engine(&mut map, name, 0.0);
        assert_eq!(map.busiest_percent(), Some(0.0));
    }
}
