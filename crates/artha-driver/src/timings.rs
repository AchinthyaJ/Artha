//! Day-1 per-stage profiling infrastructure (Correction 2).
//!
//! Zero external dependencies: uses `std::time::Instant` and Linux x86_64 `getrusage`.

use std::time::{Duration, Instant};

#[derive(Copy, Clone, Debug, Default)]
pub struct ResourceUsage {
    pub user_us: u64,
    pub sys_us: u64,
    pub max_rss_kib: u64,
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[allow(unsafe_code)]
pub fn read_rusage(children: bool) -> ResourceUsage {
    const RUSAGE_SELF: i32 = 0;
    const RUSAGE_CHILDREN: i32 = -1;

    #[repr(C)]
    struct TimeVal {
        tv_sec: i64,
        tv_usec: i64,
    }

    #[repr(C)]
    struct RUsage {
        ru_utime: TimeVal,
        ru_stime: TimeVal,
        ru_maxrss: i64,
        _rest: [i64; 13],
    }

    extern "C" {
        fn getrusage(who: i32, usage: *mut RUsage) -> i32;
    }

    let mut ru = std::mem::MaybeUninit::<RUsage>::zeroed();
    let who = if children { RUSAGE_CHILDREN } else { RUSAGE_SELF };
    // SAFETY: `ru` points to valid writable storage sized exactly for Linux x86_64 `struct rusage`.
    let rc = unsafe { getrusage(who, ru.as_mut_ptr()) };
    if rc != 0 {
        return ResourceUsage::default();
    }
    let ru = unsafe { ru.assume_init() };
    let to_us = |tv: &TimeVal| -> u64 {
        (tv.tv_sec.max(0) as u64)
            .saturating_mul(1_000_000)
            .saturating_add(tv.tv_usec.max(0) as u64)
    };
    ResourceUsage {
        user_us: to_us(&ru.ru_utime),
        sys_us: to_us(&ru.ru_stime),
        max_rss_kib: ru.ru_maxrss.max(0) as u64,
    }
}

#[cfg(all(target_os = "windows", target_arch = "x86_64"))]
#[allow(unsafe_code)]
pub fn read_rusage(children: bool) -> ResourceUsage {
    if children {
        return ResourceUsage::default();
    }

    #[repr(C)]
    #[derive(Copy, Clone, Default)]
    struct FileTime {
        dw_low_date_time: u32,
        dw_high_date_time: u32,
    }

    #[repr(C)]
    struct ProcessMemoryCounters {
        cb: u32,
        page_fault_count: u32,
        peak_working_set_size: usize,
        working_set_size: usize,
        quota_peak_paged_pool_usage: usize,
        quota_paged_pool_usage: usize,
        quota_peak_non_paged_pool_usage: usize,
        quota_non_paged_pool_usage: usize,
        pagefile_usage: usize,
        peak_pagefile_usage: usize,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcess() -> *mut core::ffi::c_void;
        fn GetProcessTimes(
            process: *mut core::ffi::c_void,
            creation: *mut FileTime,
            exit: *mut FileTime,
            kernel: *mut FileTime,
            user: *mut FileTime,
        ) -> i32;
        fn K32GetProcessMemoryInfo(
            process: *mut core::ffi::c_void,
            ppsmem_counters: *mut ProcessMemoryCounters,
            cb: u32,
        ) -> i32;
    }

    let mut creation = FileTime::default();
    let mut exit = FileTime::default();
    let mut kernel = FileTime::default();
    let mut user = FileTime::default();
    let mut pmc = std::mem::MaybeUninit::<ProcessMemoryCounters>::zeroed();
    let cb = std::mem::size_of::<ProcessMemoryCounters>() as u32;

    // SAFETY: Valid writable structs sized for Win64 kernel32 APIs; pseudo-handle
    // returned by `GetCurrentProcess` does not require closing.
    unsafe {
        let proc = GetCurrentProcess();
        let ft_to_us = |ft: FileTime| -> u64 {
            (((ft.dw_high_date_time as u64) << 32) | (ft.dw_low_date_time as u64)) / 10
        };
        let (user_us, sys_us) = if GetProcessTimes(proc, &mut creation, &mut exit, &mut kernel, &mut user) != 0 {
            (ft_to_us(user), ft_to_us(kernel))
        } else {
            (0, 0)
        };
        let max_rss_kib = if K32GetProcessMemoryInfo(proc, pmc.as_mut_ptr(), cb) != 0 {
            (pmc.assume_init().peak_working_set_size / 1024) as u64
        } else {
            0
        };
        ResourceUsage {
            user_us,
            sys_us,
            max_rss_kib,
        }
    }
}

#[cfg(not(any(
    all(target_os = "linux", target_arch = "x86_64"),
    all(target_os = "windows", target_arch = "x86_64"),
)))]
pub fn read_rusage(_children: bool) -> ResourceUsage {
    ResourceUsage::default()
}

#[derive(Clone, Debug)]
pub struct StageTiming {
    pub name: &'static str,
    pub wall_us: u64,
    pub cpu_user_us: u64,
    pub cpu_sys_us: u64,
}

#[derive(Clone, Debug, Default)]
pub struct Counters {
    pub source_bytes: usize,
    pub tokens: usize,
    pub ast_nodes: usize,
    pub hir_nodes: usize,
    pub air_insts_pre: usize,
    pub air_insts_post: usize,
    pub mono_instantiations_raw: usize,
    pub mono_instantiations_dedup: usize,
    pub object_bytes: usize,
    pub binary_bytes: usize,
    pub native_cache_hits: usize,
    pub native_cache_misses: usize,
    pub cgu_cache_hits: usize,
    pub cgu_cache_misses: usize,
}

#[derive(Debug)]
pub struct Timings {
    start_wall: Instant,
    start_self: ResourceUsage,
    start_children: ResourceUsage,
    pub stages: Vec<StageTiming>,
    pub counters: Counters,
}

impl Timings {
    pub fn start() -> Self {
        Timings {
            start_wall: Instant::now(),
            start_self: read_rusage(false),
            start_children: read_rusage(true),
            stages: Vec::with_capacity(16),
            counters: Counters::default(),
        }
    }

    pub fn measure<T>(&mut self, name: &'static str, f: impl FnOnce() -> T) -> T {
        let w0 = Instant::now();
        let r0 = read_rusage(false);
        let c0 = read_rusage(true);
        let out = f();
        let wall_us = w0.elapsed().as_micros() as u64;
        let r1 = read_rusage(false);
        let c1 = read_rusage(true);
        self.stages.push(StageTiming {
            name,
            wall_us,
            cpu_user_us: r1
                .user_us
                .saturating_sub(r0.user_us)
                .saturating_add(c1.user_us.saturating_sub(c0.user_us)),
            cpu_sys_us: r1
                .sys_us
                .saturating_sub(r0.sys_us)
                .saturating_add(c1.sys_us.saturating_sub(c0.sys_us)),
        });
        out
    }

    pub fn total_wall(&self) -> Duration {
        self.start_wall.elapsed()
    }

    pub fn peak_rss_kib(&self) -> u64 {
        read_rusage(false).max_rss_kib
    }

    pub fn child_peak_rss_kib(&self) -> u64 {
        read_rusage(true).max_rss_kib
    }

    pub fn format_table(&self) -> String {
        let total_us = self.total_wall().as_micros() as u64;
        let mut s = String::new();
        s.push_str("stage                  wall_ms   cpu_ms    share\n");
        s.push_str("------------------------------------------------\n");
        for st in &self.stages {
            let wall_ms = st.wall_us as f64 / 1000.0;
            let cpu_ms = (st.cpu_user_us + st.cpu_sys_us) as f64 / 1000.0;
            let pct = if total_us > 0 {
                (st.wall_us as f64 / total_us as f64) * 100.0
            } else {
                0.0
            };
            s.push_str(&format!("{:<22} {:7.3}  {:7.3}  {:6.1}%\n", st.name, wall_ms, cpu_ms, pct));
        }
        let end_self = read_rusage(false);
        let end_child = read_rusage(true);
        let total_cpu_ms = ((end_self.user_us.saturating_sub(self.start_self.user_us))
            + (end_self.sys_us.saturating_sub(self.start_self.sys_us))
            + (end_child.user_us.saturating_sub(self.start_children.user_us))
            + (end_child.sys_us.saturating_sub(self.start_children.sys_us)))
            as f64
            / 1000.0;
        s.push_str("------------------------------------------------\n");
        s.push_str(&format!(
            "total                  {:7.3}  {:7.3}   100.0%\n",
            total_us as f64 / 1000.0,
            total_cpu_ms
        ));
        s.push_str(&format!(
            "peak_rss_kib={} child_peak_rss_kib={} bytes={} tokens={} obj={} bin={} cache(native={}/{},cgu={}/{})\n",
            self.peak_rss_kib(),
            self.child_peak_rss_kib(),
            self.counters.source_bytes,
            self.counters.tokens,
            self.counters.object_bytes,
            self.counters.binary_bytes,
            self.counters.native_cache_hits,
            self.counters.native_cache_hits + self.counters.native_cache_misses,
            self.counters.cgu_cache_hits,
            self.counters.cgu_cache_hits + self.counters.cgu_cache_misses
        ));
        s
    }

    pub fn format_jsonl(&self) -> String {
        let total_us = self.total_wall().as_micros() as u64;
        let mut stages = String::from("[");
        for (i, st) in self.stages.iter().enumerate() {
            if i > 0 {
                stages.push(',');
            }
            stages.push_str(&format!(
                "{{\"name\":\"{}\",\"wall_us\":{},\"user_us\":{},\"sys_us\":{}}}",
                st.name, st.wall_us, st.cpu_user_us, st.cpu_sys_us
            ));
        }
        stages.push(']');
        format!(
            "{{\"total_wall_us\":{},\"peak_rss_kib\":{},\"child_peak_rss_kib\":{},\"source_bytes\":{},\"tokens\":{},\"ast_nodes\":{},\"hir_nodes\":{},\"air_insts_pre\":{},\"air_insts_post\":{},\"mono_raw\":{},\"mono_dedup\":{},\"object_bytes\":{},\"binary_bytes\":{},\"native_cache_hits\":{},\"native_cache_misses\":{},\"cgu_cache_hits\":{},\"cgu_cache_misses\":{},\"stages\":{}}}",
            total_us,
            self.peak_rss_kib(),
            self.child_peak_rss_kib(),
            self.counters.source_bytes,
            self.counters.tokens,
            self.counters.ast_nodes,
            self.counters.hir_nodes,
            self.counters.air_insts_pre,
            self.counters.air_insts_post,
            self.counters.mono_instantiations_raw,
            self.counters.mono_instantiations_dedup,
            self.counters.object_bytes,
            self.counters.binary_bytes,
            self.counters.native_cache_hits,
            self.counters.native_cache_misses,
            self.counters.cgu_cache_hits,
            self.counters.cgu_cache_misses,
            stages
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timings_records_stage_and_rss() {
        let mut t = Timings::start();
        let val = t.measure("work", || {
            let mut acc = 0u64;
            for i in 0..10_000 {
                acc = acc.wrapping_add(i);
            }
            acc
        });
        assert_eq!(val, 49_995_000);
        assert_eq!(t.stages.len(), 1);
        assert!(t.peak_rss_kib() > 0);
        assert!(t.format_jsonl().contains("\"name\":\"work\""));
    }
}
