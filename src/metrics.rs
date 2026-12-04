//! Lightweight performance sampling for the on-screen diagnostics HUD.
use std::{
    sync::{Arc, RwLock},
    thread,
    time::{Duration, Instant},
};

use sysinfo::System;

#[derive(Debug, Clone, Copy, Default)]
pub struct PerformanceSnapshot {
    pub fps: f32,
    pub cpu_percent: f32,
    pub ram_used_gb: f32,
    pub ram_percent: f32,
    pub gpu_percent: Option<f32>,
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

                // CPU usage is calculated from two samples, not a single instant.
                thread::sleep(Duration::from_millis(250));
                let mut gpu_monitor = GpuMonitor::new();

                loop {
                    system.refresh_cpu_usage();
                    system.refresh_memory();

                    let total_memory = system.total_memory();
                    let used_memory = system.used_memory();
                    let ram_percent = if total_memory > 0 {
                        used_memory as f32 / total_memory as f32 * 100.0
                    } else {
                        0.0
                    };
                    let gpu_percent = gpu_monitor.as_mut().and_then(GpuMonitor::sample);

                    let mut snapshot = worker_shared
                        .write()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    snapshot.cpu_percent = system.global_cpu_usage().clamp(0.0, 100.0);
                    snapshot.ram_used_gb = used_memory as f32 / 1_073_741_824.0;
                    snapshot.ram_percent = ram_percent.clamp(0.0, 100.0);
                    snapshot.gpu_percent = gpu_percent;
                    drop(snapshot);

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
        *self
            .shared
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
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
    union PdhValue {
        _long_value: i32,
        double_value: f64,
        _large_value: i64,
        _ansi_string: *const i8,
        _wide_string: *const u16,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct PdhFormattedCounterValue {
        status: u32,
        value: PdhValue,
    }

    #[repr(C)]
    struct PdhFormattedCounterValueItemW {
        name: *mut u16,
        value: PdhFormattedCounterValue,
    }

    #[link(name = "pdh")]
    unsafe extern "system" {
        fn PdhOpenQueryW(
            data_source: *const u16,
            user_data: usize,
            query: *mut PdhQuery,
        ) -> u32;
        fn PdhAddEnglishCounterW(
            query: PdhQuery,
            full_counter_path: *const u16,
            user_data: usize,
            counter: *mut PdhCounter,
        ) -> u32;
        fn PdhCollectQueryData(query: PdhQuery) -> u32;
        fn PdhGetFormattedCounterArrayW(
            counter: PdhCounter,
            format: u32,
            buffer_size: *mut u32,
            item_count: *mut u32,
            items: *mut PdhFormattedCounterValueItemW,
        ) -> u32;
        fn PdhCloseQuery(query: PdhQuery) -> u32;
    }

    pub struct GpuMonitor {
        query: PdhQuery,
        counter: PdhCounter,
    }

    impl GpuMonitor {
        pub fn new() -> Option<Self> {
            let mut query = ptr::null_mut();
            let open_status = unsafe { PdhOpenQueryW(ptr::null(), 0, &mut query) };
            if open_status != 0 {
                log::warn!("Could not open Windows GPU performance-counter query: {open_status:#x}");
                return None;
            }

            let path: Vec<u16> = "\\\\GPU Engine(*)\\\\Utilization Percentage"
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let mut counter = ptr::null_mut();
            let add_status =
                unsafe { PdhAddEnglishCounterW(query, path.as_ptr(), 0, &mut counter) };
            if add_status != 0 {
                log::warn!("Could not add the Windows GPU Engine counter: {add_status:#x}");
                unsafe { PdhCloseQuery(query) };
                return None;
            }

            let _ = unsafe { PdhCollectQueryData(query) };
            Some(Self { query, counter })
        }

        pub fn sample(&mut self) -> Option<f32> {
            if unsafe { PdhCollectQueryData(self.query) } != 0 {
                return None;
            }

            let mut buffer_size = 0_u32;
            let mut item_count = 0_u32;
            let first_status = unsafe {
                PdhGetFormattedCounterArrayW(
                    self.counter,
                    PDH_FMT_DOUBLE,
                    &mut buffer_size,
                    &mut item_count,
                    ptr::null_mut(),
                )
            };
            if first_status != PDH_MORE_DATA && first_status != 0 {
                return None;
            }
            if buffer_size == 0 || item_count == 0 {
                return None;
            }

            let word_count = (buffer_size as usize).div_ceil(size_of::<usize>());
            let mut storage = vec![0_usize; word_count];
            let read_status = unsafe {
                PdhGetFormattedCounterArrayW(
                    self.counter,
                    PDH_FMT_DOUBLE,
                    &mut buffer_size,
                    &mut item_count,
                    storage
                        .as_mut_ptr()
                        .cast::<PdhFormattedCounterValueItemW>(),
                )
            };
            if read_status != 0 {
                return None;
            }

            let items = storage.as_ptr().cast::<PdhFormattedCounterValueItemW>();
            let mut total_3d_usage = 0.0_f64;
            let mut found_3d_engine = false;

            for index in 0..item_count as usize {
                let item = unsafe { &*items.add(index) };
                if item.value.status != PDH_CSTATUS_VALID_DATA
                    && item.value.status != PDH_CSTATUS_NEW_DATA
                {
                    continue;
                }

                let instance_name = unsafe { wide_string(item.name) };
                if !instance_name.to_ascii_uppercase().contains("ENGTYPE_3D") {
                    continue;
                }

                let value = unsafe { item.value.value.double_value };
                if value.is_finite() {
                    total_3d_usage += value.max(0.0);
                    found_3d_engine = true;
                }
            }

            found_3d_engine.then_some(total_3d_usage.clamp(0.0, 100.0) as f32)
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
