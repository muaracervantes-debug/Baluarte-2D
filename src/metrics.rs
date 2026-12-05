//! Lightweight system telemetry for the diagnostics HUD and benchmark reports.
use std::{
    sync::{Arc, RwLock},
    thread,
    time::{Duration, Instant},
};

use serde::Serialize;
use sysinfo::{get_current_pid, ProcessesToUpdate, System};

#[derive(Debug, Clone, Default, Serialize)]
pub struct SystemTelemetry {
    pub operating_system: Option<String>,
    pub os_version: Option<String>,
    pub kernel_version: Option<String>,
    pub host_name: Option<String>,
    pub cpu_brand: Option<String>,
    pub logical_cpu_threads: usize,
    pub physical_cpu_cores: Option<usize>,
    pub total_ram_bytes: u64,
    pub available_ram_bytes: u64,
    pub system_ram_used_bytes: u64,
    pub system_cpu_percent: f32,
    pub logical_cpu_core_usage_percent: Vec<f32>,
    /// Process CPU can exceed 100% when the process uses multiple logical cores.
    pub process_cpu_percent: Option<f32>,
    pub process_ram_bytes: Option<u64>,
    pub process_virtual_memory_bytes: Option<u64>,
    /// Aggregate utilization of Windows 3D engine counters; unavailable elsewhere.
    pub gpu_3d_percent: Option<f32>,
}

#[derive(Debug, Clone, Default)]
pub struct PerformanceSnapshot {
    pub fps: f32,
    pub cpu_percent: f32,
    pub ram_used_gb: f32,
    pub ram_percent: f32,
    pub gpu_percent: Option<f32>,
    pub system: Arc<SystemTelemetry>,
}

pub struct PerformanceMonitor {
    shared: Arc<RwLock<PerformanceSnapshot>>,
    fps_window_started: Instant,
    frames_in_window: u32,
}

impl PerformanceMonitor {
    pub fn new() -> Self {
        let shared = Arc::new(RwLock::new(PerformanceSnapshot::default()));
        let worker_shared = Arc::clone(&shared);

        thread::Builder::new()
            .name("baluarte-performance-monitor".to_owned())
            .spawn(move || {
                let mut system = System::new();
                system.refresh_memory();
                system.refresh_cpu_usage();
                let pid = get_current_pid().ok();

                // CPU usage is derived from successive samples, so prime the counters.
                thread::sleep(Duration::from_millis(250));
                let static_telemetry = SystemTelemetry {
                    operating_system: System::name(),
                    os_version: System::os_version(),
                    kernel_version: System::kernel_version(),
                    host_name: System::host_name(),
                    cpu_brand: system.cpus().first().map(|cpu| cpu.brand().to_owned()),
                    logical_cpu_threads: system.cpus().len(),
                    physical_cpu_cores: System::physical_core_count(),
                    total_ram_bytes: system.total_memory(),
                    ..SystemTelemetry::default()
                };
                let mut gpu_monitor = GpuMonitor::new();

                loop {
                    system.refresh_cpu_usage();
                    system.refresh_memory();
                    if let Some(pid) = pid {
                        let pids = [pid];
                        system.refresh_processes(ProcessesToUpdate::Some(&pids), true);
                    }

                    let process = pid.and_then(|process_id| system.process(process_id));
                    let mut telemetry = static_telemetry.clone();
                    telemetry.available_ram_bytes = system.available_memory();
                    telemetry.system_ram_used_bytes = system.used_memory();
                    telemetry.system_cpu_percent = system.global_cpu_usage();
                    telemetry.logical_cpu_core_usage_percent =
                        system.cpus().iter().map(|cpu| cpu.cpu_usage()).collect();
                    telemetry.process_cpu_percent = process.map(|entry| entry.cpu_usage());
                    telemetry.process_ram_bytes = process.map(|entry| entry.memory());
                    telemetry.process_virtual_memory_bytes =
                        process.map(|entry| entry.virtual_memory());
                    telemetry.gpu_3d_percent = gpu_monitor.as_mut().and_then(GpuMonitor::sample);

                    let mut snapshot = worker_shared
                        .write()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    snapshot.cpu_percent = telemetry.system_cpu_percent;
                    snapshot.ram_used_gb = telemetry.system_ram_used_bytes as f32 / 1_073_741_824.0;
                    snapshot.ram_percent = if telemetry.total_ram_bytes > 0 {
                        telemetry.system_ram_used_bytes as f32 / telemetry.total_ram_bytes as f32
                            * 100.0
                    } else {
                        0.0
                    };
                    snapshot.gpu_percent = telemetry.gpu_3d_percent;
                    // Share the latest immutable telemetry snapshot. Cloning the HUD
                    // snapshot on every frame must not allocate copies of CPU/OS strings.
                    snapshot.system = Arc::new(telemetry);
                    drop(snapshot);

                    // Keep hardware sampling off the render thread.
                    thread::sleep(Duration::from_millis(500));
                }
            })
            .expect("could not start the performance-monitor thread");

        Self {
            shared,
            fps_window_started: Instant::now(),
            frames_in_window: 0,
        }
    }

    /// Updates the displayed FPS as an average over a rolling half-second window.
    pub fn record_frame(&mut self, now: Instant) {
        self.frames_in_window = self.frames_in_window.saturating_add(1);
        let elapsed = now.duration_since(self.fps_window_started);
        if elapsed < Duration::from_millis(500) {
            return;
        }

        let fps = self.frames_in_window as f32 / elapsed.as_secs_f32().max(0.001);
        let mut snapshot = self
            .shared
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        snapshot.fps = fps;
        drop(snapshot);

        self.frames_in_window = 0;
        self.fps_window_started = now;
    }

    pub fn snapshot(&self) -> PerformanceSnapshot {
        self.shared
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}

#[cfg(windows)]
use gpu_pdh::GpuMonitor;

#[cfg(not(windows))]
struct GpuMonitor;

#[cfg(not(windows))]
impl GpuMonitor {
    fn new() -> Option<Self> {
        Some(Self)
    }

    fn sample(&mut self) -> Option<f32> {
        None
    }
}

#[cfg(windows)]
mod gpu_pdh {
    use std::{ffi::c_void, mem::size_of, ptr};

    type PdhQuery = *mut c_void;
    type PdhCounter = *mut c_void;

    const PDH_FMT_DOUBLE: u32 = 0x0000_0200;
    const PDH_MORE_DATA: u32 = 0x8000_07D2;
    const PDH_CSTATUS_VALID_DATA: u32 = 0;
    const PDH_CSTATUS_NEW_DATA: u32 = 1;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Guid {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct PdhDataItemPathElementsW {
        machine_name: *mut u16,
        object_guid: Guid,
        item_id: u32,
        instance_name: *mut u16,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct PdhCounterPathElementsW {
        machine_name: *mut u16,
        object_name: *mut u16,
        instance_name: *mut u16,
        parent_instance: *mut u16,
        instance_index: u32,
        counter_name: *mut u16,
    }

    #[repr(C)]
    union PdhCounterInfoPath {
        data_item_path: PdhDataItemPathElementsW,
        counter_path: PdhCounterPathElementsW,
    }

    // Layout follows PDH_COUNTER_INFO_W. The union keeps the pointer offsets
    // correct on both 32-bit and 64-bit Windows targets.
    #[repr(C)]
    struct PdhCounterInfoW {
        length: u32,
        counter_type: u32,
        version: u32,
        status: u32,
        scale: i32,
        default_scale: i32,
        user_data: usize,
        query_user_data: usize,
        full_path: *mut u16,
        path: PdhCounterInfoPath,
        explain_text: *mut u16,
        data_buffer: [u32; 1],
    }

    #[repr(C)]
    union PdhValue {
        long_value: i32,
        double_value: f64,
        large_value: i64,
        ansi_string: *const i8,
        wide_string: *const u16,
    }

    #[repr(C)]
    struct PdhFormattedCounterValue {
        status: u32,
        value: PdhValue,
    }

    #[link(name = "pdh")]
    unsafe extern "system" {
        fn PdhOpenQueryW(data_source: *const u16, user_data: usize, query: *mut PdhQuery) -> u32;
        fn PdhAddEnglishCounterW(
            query: PdhQuery,
            full_counter_path: *const u16,
            user_data: usize,
            counter: *mut PdhCounter,
        ) -> u32;
        fn PdhGetCounterInfoW(
            counter: PdhCounter,
            retrieve_explain_text: i32,
            buffer_size: *mut u32,
            info: *mut PdhCounterInfoW,
        ) -> u32;
        fn PdhExpandWildCardPathW(
            data_source: *const u16,
            wildcard_path: *const u16,
            expanded_path_list: *mut u16,
            path_list_length: *mut u32,
            flags: u32,
        ) -> u32;
        fn PdhAddCounterW(
            query: PdhQuery,
            full_counter_path: *const u16,
            user_data: usize,
            counter: *mut PdhCounter,
        ) -> u32;
        fn PdhRemoveCounter(counter: PdhCounter) -> u32;
        fn PdhCollectQueryData(query: PdhQuery) -> u32;
        fn PdhGetFormattedCounterValue(
            counter: PdhCounter,
            format: u32,
            counter_type: *mut u32,
            value: *mut PdhFormattedCounterValue,
        ) -> u32;
        fn PdhCloseQuery(query: PdhQuery) -> u32;
    }

    pub struct GpuMonitor {
        query: PdhQuery,
        counters: Vec<PdhCounter>,
    }

    impl GpuMonitor {
        pub fn new() -> Option<Self> {
            let mut query = ptr::null_mut();
            let open_status = unsafe { PdhOpenQueryW(ptr::null(), 0, &mut query) };
            if open_status != 0 {
                log::warn!(
                    "Could not open Windows GPU performance-counter query: {open_status:#x}"
                );
                return None;
            }

            let mut monitor = Self {
                query,
                counters: Vec::new(),
            };

            // PdhAddEnglishCounterW localizes the fixed parts of this wildcard
            // path. Windows requires retrieving that localized path, expanding
            // the wildcard, then adding each concrete counter separately.
            let wildcard: Vec<u16> = "\\GPU Engine(*)\\Utilization Percentage"
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let mut wildcard_counter = ptr::null_mut();
            let add_status = unsafe {
                PdhAddEnglishCounterW(query, wildcard.as_ptr(), 0, &mut wildcard_counter)
            };
            if add_status != 0 {
                log::warn!("Could not add Windows GPU Engine wildcard counter: {add_status:#x}");
                return None;
            }

            let mut info_size = 0_u32;
            let info_status =
                unsafe { PdhGetCounterInfoW(wildcard_counter, 0, &mut info_size, ptr::null_mut()) };
            if info_status != PDH_MORE_DATA || info_size == 0 {
                log::warn!("Could not query the localized GPU counter path: {info_status:#x}");
                unsafe {
                    PdhRemoveCounter(wildcard_counter);
                }
                return None;
            }

            let info_words = (info_size as usize).div_ceil(size_of::<usize>());
            let mut info_storage = vec![0_usize; info_words];
            let info_status = unsafe {
                PdhGetCounterInfoW(
                    wildcard_counter,
                    0,
                    &mut info_size,
                    info_storage.as_mut_ptr().cast::<PdhCounterInfoW>(),
                )
            };
            if info_status != 0 {
                log::warn!("Could not read the localized GPU counter path: {info_status:#x}");
                unsafe {
                    PdhRemoveCounter(wildcard_counter);
                }
                return None;
            }

            let info = info_storage.as_ptr().cast::<PdhCounterInfoW>();
            let localized_path = unsafe { wide_string((*info).full_path) };
            unsafe {
                PdhRemoveCounter(wildcard_counter);
            }
            if localized_path.is_empty() {
                log::warn!("Windows returned an empty localized GPU counter path.");
                return None;
            }

            let localized_path_wide: Vec<u16> = localized_path
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let mut expanded_size = 0_u32;
            let expand_status = unsafe {
                PdhExpandWildCardPathW(
                    ptr::null(),
                    localized_path_wide.as_ptr(),
                    ptr::null_mut(),
                    &mut expanded_size,
                    0,
                )
            };
            if expand_status != PDH_MORE_DATA || expanded_size == 0 {
                log::warn!("Could not enumerate Windows GPU counters: {expand_status:#x}");
                return None;
            }

            let mut expanded_paths = vec![0_u16; expanded_size as usize];
            let expand_status = unsafe {
                PdhExpandWildCardPathW(
                    ptr::null(),
                    localized_path_wide.as_ptr(),
                    expanded_paths.as_mut_ptr(),
                    &mut expanded_size,
                    0,
                )
            };
            if expand_status != 0 {
                log::warn!("Could not read Windows GPU counter instances: {expand_status:#x}");
                return None;
            }

            // The API returns a MULTI_SZ (one NUL-terminated path per counter).
            let mut cursor = 0;
            while cursor < expanded_paths.len() && expanded_paths[cursor] != 0 {
                let start = cursor;
                while cursor < expanded_paths.len() && expanded_paths[cursor] != 0 {
                    cursor += 1;
                }
                let path = String::from_utf16_lossy(&expanded_paths[start..cursor]);
                cursor += 1;

                if !path.to_ascii_uppercase().contains("ENGTYPE_3D") {
                    continue;
                }

                let path_wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
                let mut counter = ptr::null_mut();
                let status = unsafe { PdhAddCounterW(query, path_wide.as_ptr(), 0, &mut counter) };
                if status == 0 {
                    monitor.counters.push(counter);
                }
            }

            if monitor.counters.is_empty() {
                log::warn!("No Windows GPU 3D engine counters were found.");
                return None;
            }

            // Prime the counters; PDH needs successive samples for rate counters.
            let _ = unsafe { PdhCollectQueryData(query) };
            Some(monitor)
        }

        pub fn sample(&mut self) -> Option<f32> {
            if unsafe { PdhCollectQueryData(self.query) } != 0 {
                return None;
            }

            let mut total_3d_usage = 0.0_f64;
            let mut found_valid_counter = false;

            for &counter in &self.counters {
                let mut formatted = PdhFormattedCounterValue {
                    status: u32::MAX,
                    value: PdhValue { double_value: 0.0 },
                };
                let status = unsafe {
                    PdhGetFormattedCounterValue(
                        counter,
                        PDH_FMT_DOUBLE,
                        ptr::null_mut(),
                        &mut formatted,
                    )
                };
                if status != 0
                    || (formatted.status != PDH_CSTATUS_VALID_DATA
                        && formatted.status != PDH_CSTATUS_NEW_DATA)
                {
                    continue;
                }

                let value = unsafe { formatted.value.double_value };
                if value.is_finite() {
                    total_3d_usage += value.max(0.0);
                    found_valid_counter = true;
                }
            }

            found_valid_counter.then_some(total_3d_usage.clamp(0.0, 100.0) as f32)
        }
    }

    impl Drop for GpuMonitor {
        fn drop(&mut self) {
            if !self.query.is_null() {
                unsafe {
                    PdhCloseQuery(self.query);
                }
            }
        }
    }

    unsafe fn wide_string(pointer: *const u16) -> String {
        if pointer.is_null() {
            return String::new();
        }
        let mut length = 0;
        while unsafe { *pointer.add(length) } != 0 {
            length += 1;
        }
        String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(pointer, length) })
    }
}
