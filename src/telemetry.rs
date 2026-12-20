//! Lightweight RSS and PDF rendering telemetry.
//!
//! Enabled in debug builds and when compiled with `--features mem-telemetry`.
//! Outside those configurations every recording call compiles away to a no-op.

#[cfg(any(debug_assertions, feature = "mem-telemetry"))]
mod inner {
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
    use std::time::Duration;

    const LARGE_RASTER_LOG_BYTES: usize = 12 * 1024 * 1024;

    static SHARP_CACHE_BYTES: AtomicUsize = AtomicUsize::new(0);
    static SHARP_CACHE_COUNT: AtomicUsize = AtomicUsize::new(0);
    static PREVIEW_CACHE_BYTES: AtomicUsize = AtomicUsize::new(0);
    static PENDING_DROP_BYTES: AtomicUsize = AtomicUsize::new(0);
    static PENDING_DROP_COUNT: AtomicUsize = AtomicUsize::new(0);
    static WORD_CACHE_PAGES: AtomicUsize = AtomicUsize::new(0);
    static ACTIVE_ENGINE_PAGES: AtomicUsize = AtomicUsize::new(0);
    static CANCELLED_TASKS: AtomicU64 = AtomicU64::new(0);
    static LAST_PREVIEW_US: AtomicU64 = AtomicU64::new(0);
    static LAST_PAGE_US: AtomicU64 = AtomicU64::new(0);
    static TOTAL_PREVIEWS_RENDERED: AtomicU64 = AtomicU64::new(0);
    static TOTAL_PAGES_RENDERED: AtomicU64 = AtomicU64::new(0);
    static SESSION_REOPENS: AtomicU64 = AtomicU64::new(0);
    static LAST_ALLOC_BYTES: AtomicUsize = AtomicUsize::new(0);
    static LAST_ALLOC_PAGE: AtomicUsize = AtomicUsize::new(0);
    static LAST_ALLOC_W: AtomicUsize = AtomicUsize::new(0);
    static LAST_ALLOC_H: AtomicUsize = AtomicUsize::new(0);
    static LAST_ALLOC_CLIPPED: AtomicBool = AtomicBool::new(false);
    static LOGGED_HWM_KB: AtomicU64 = AtomicU64::new(0);

    static MEM_LOG_ENABLED: OnceLock<bool> = OnceLock::new();

    fn mem_log_enabled() -> bool {
        *MEM_LOG_ENABLED.get_or_init(|| std::env::var_os("IRIS_MEM_LOG").is_some())
    }

    #[allow(dead_code)]
    #[derive(Clone, Copy, Debug, Default)]
    pub struct MemorySnapshot {
        pub vm_rss_kb: u64,
        pub vm_hwm_kb: u64,
        pub rss_anon_kb: u64,
        pub rss_file_kb: u64,
        pub threads: u64,
        pub sharp_cache_bytes: usize,
        pub sharp_cache_count: usize,
        pub preview_cache_bytes: usize,
        pub pending_drop_bytes: usize,
        pub pending_drop_count: usize,
        pub word_cache_pages: usize,
        pub active_engine_pages: usize,
        pub cancelled_tasks: u64,
        pub last_preview_us: u64,
        pub last_page_us: u64,
        pub previews_rendered: u64,
        pub pages_rendered: u64,
        pub session_reopens: u64,
        pub last_alloc_bytes: usize,
        pub last_alloc_page: usize,
        pub last_alloc_w: usize,
        pub last_alloc_h: usize,
        pub last_alloc_clipped: bool,
    }

    impl MemorySnapshot {
        pub fn vm_rss_mb(self) -> f64 {
            self.vm_rss_kb as f64 / 1024.0
        }

        pub fn vm_hwm_mb(self) -> f64 {
            self.vm_hwm_kb as f64 / 1024.0
        }

        pub fn sharp_cache_mb(self) -> f64 {
            self.sharp_cache_bytes as f64 / (1024.0 * 1024.0)
        }

        pub fn preview_cache_mb(self) -> f64 {
            self.preview_cache_bytes as f64 / (1024.0 * 1024.0)
        }

        pub fn pending_drop_mb(self) -> f64 {
            self.pending_drop_bytes as f64 / (1024.0 * 1024.0)
        }
    }

    pub fn set_cache_state(
        sharp_bytes: usize,
        sharp_count: usize,
        preview_bytes: usize,
        drop_bytes: usize,
        drop_count: usize,
    ) {
        SHARP_CACHE_BYTES.store(sharp_bytes, Ordering::Relaxed);
        SHARP_CACHE_COUNT.store(sharp_count, Ordering::Relaxed);
        PREVIEW_CACHE_BYTES.store(preview_bytes, Ordering::Relaxed);
        PENDING_DROP_BYTES.store(drop_bytes, Ordering::Relaxed);
        PENDING_DROP_COUNT.store(drop_count, Ordering::Relaxed);
    }

    pub fn set_word_cache_pages(count: usize) {
        WORD_CACHE_PAGES.store(count, Ordering::Relaxed);
    }

    pub fn set_active_engine_pages(count: usize) {
        ACTIVE_ENGINE_PAGES.store(count, Ordering::Relaxed);
    }

    pub fn record_cancelled() {
        CANCELLED_TASKS.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_preview_render(duration: Duration) {
        LAST_PREVIEW_US.store(
            duration.as_micros().min(u64::MAX as u128) as u64,
            Ordering::Relaxed,
        );
        TOTAL_PREVIEWS_RENDERED.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_page_render(duration: Duration) {
        LAST_PAGE_US.store(
            duration.as_micros().min(u64::MAX as u128) as u64,
            Ordering::Relaxed,
        );
        TOTAL_PAGES_RENDERED.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_session_reopen() {
        SESSION_REOPENS.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_raster_alloc(
        page_index: usize,
        full_w: i32,
        full_h: i32,
        tile_w: i32,
        tile_h: i32,
        clipped: bool,
        byte_len: usize,
    ) {
        LAST_ALLOC_BYTES.store(byte_len, Ordering::Relaxed);
        LAST_ALLOC_PAGE.store(page_index, Ordering::Relaxed);
        LAST_ALLOC_W.store(tile_w.max(0) as usize, Ordering::Relaxed);
        LAST_ALLOC_H.store(tile_h.max(0) as usize, Ordering::Relaxed);
        LAST_ALLOC_CLIPPED.store(clipped, Ordering::Relaxed);

        if mem_log_enabled() && byte_len >= LARGE_RASTER_LOG_BYTES {
            let (rss_kb, hwm_kb, anon_kb, _, _) = read_proc_status_kb();
            eprintln!(
                "[iris-mem:alloc] p={} full={}x{} buf={}x{}({}) size={:.2}MiB RSS={:.1}MiB HWM={:.1}MiB anon={:.1}MiB",
                page_index + 1,
                full_w,
                full_h,
                tile_w,
                tile_h,
                if clipped { "clip" } else { "full" },
                byte_len as f64 / (1024.0 * 1024.0),
                rss_kb as f64 / 1024.0,
                hwm_kb as f64 / 1024.0,
                anon_kb as f64 / 1024.0,
            );
        }
    }

    #[cfg(target_os = "linux")]
    fn read_proc_status_kb() -> (u64, u64, u64, u64, u64) {
        let Ok(status) = std::fs::read_to_string("/proc/self/status") else {
            return (0, 0, 0, 0, 0);
        };
        let (mut rss, mut hwm, mut anon, mut file, mut threads) = (0, 0, 0, 0, 0);
        for line in status.lines() {
            if let Some(rest) = line.strip_prefix("VmRSS:") {
                rss = parse_num(rest);
            } else if let Some(rest) = line.strip_prefix("VmHWM:") {
                hwm = parse_num(rest);
            } else if let Some(rest) = line.strip_prefix("RssAnon:") {
                anon = parse_num(rest);
            } else if let Some(rest) = line.strip_prefix("RssFile:") {
                file = parse_num(rest);
            } else if let Some(rest) = line.strip_prefix("Threads:") {
                threads = parse_num(rest);
            }
        }
        (rss, hwm, anon, file, threads)
    }

    #[cfg(not(target_os = "linux"))]
    fn read_proc_status_kb() -> (u64, u64, u64, u64, u64) {
        (0, 0, 0, 0, 0)
    }

    #[cfg(target_os = "linux")]
    fn parse_num(rest: &str) -> u64 {
        rest.split_whitespace()
            .next()
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(0)
    }

    pub fn snapshot() -> MemorySnapshot {
        let (vm_rss_kb, vm_hwm_kb, rss_anon_kb, rss_file_kb, threads) = read_proc_status_kb();
        MemorySnapshot {
            vm_rss_kb,
            vm_hwm_kb,
            rss_anon_kb,
            rss_file_kb,
            threads,
            sharp_cache_bytes: SHARP_CACHE_BYTES.load(Ordering::Relaxed),
            sharp_cache_count: SHARP_CACHE_COUNT.load(Ordering::Relaxed),
            preview_cache_bytes: PREVIEW_CACHE_BYTES.load(Ordering::Relaxed),
            pending_drop_bytes: PENDING_DROP_BYTES.load(Ordering::Relaxed),
            pending_drop_count: PENDING_DROP_COUNT.load(Ordering::Relaxed),
            word_cache_pages: WORD_CACHE_PAGES.load(Ordering::Relaxed),
            active_engine_pages: ACTIVE_ENGINE_PAGES.load(Ordering::Relaxed),
            cancelled_tasks: CANCELLED_TASKS.load(Ordering::Relaxed),
            last_preview_us: LAST_PREVIEW_US.load(Ordering::Relaxed),
            last_page_us: LAST_PAGE_US.load(Ordering::Relaxed),
            previews_rendered: TOTAL_PREVIEWS_RENDERED.load(Ordering::Relaxed),
            pages_rendered: TOTAL_PAGES_RENDERED.load(Ordering::Relaxed),
            session_reopens: SESSION_REOPENS.load(Ordering::Relaxed),
            last_alloc_bytes: LAST_ALLOC_BYTES.load(Ordering::Relaxed),
            last_alloc_page: LAST_ALLOC_PAGE.load(Ordering::Relaxed),
            last_alloc_w: LAST_ALLOC_W.load(Ordering::Relaxed),
            last_alloc_h: LAST_ALLOC_H.load(Ordering::Relaxed),
            last_alloc_clipped: LAST_ALLOC_CLIPPED.load(Ordering::Relaxed),
        }
    }

    pub fn log_snapshot(tag: &str) {
        let s = snapshot();
        let prev_hwm = LOGGED_HWM_KB.fetch_max(s.vm_hwm_kb, Ordering::Relaxed);
        let peak_mark = if s.vm_hwm_kb > prev_hwm {
            " *PEAK*"
        } else {
            ""
        };
        eprintln!(
            "[iris-mem:{tag}] RSS={:.1}MiB HWM={:.1}MiB{peak_mark} (anon={:.1} file={:.1} thr={}) sharp={:.2}MiB({}) previews={:.2}MiB drops={:.2}MiB({}) words={} engine={} cancelled={} last_prev={:.1}ms last_page={:.1}ms reopens={} last_buf=p{}:{}x{}({}):{:.2}MiB",
            s.vm_rss_mb(),
            s.vm_hwm_mb(),
            s.rss_anon_kb as f64 / 1024.0,
            s.rss_file_kb as f64 / 1024.0,
            s.threads,
            s.sharp_cache_mb(),
            s.sharp_cache_count,
            s.preview_cache_mb(),
            s.pending_drop_mb(),
            s.pending_drop_count,
            s.word_cache_pages,
            s.active_engine_pages,
            s.cancelled_tasks,
            s.last_preview_us as f64 / 1000.0,
            s.last_page_us as f64 / 1000.0,
            s.session_reopens,
            s.last_alloc_page + 1,
            s.last_alloc_w,
            s.last_alloc_h,
            if s.last_alloc_clipped { "clip" } else { "full" },
            s.last_alloc_bytes as f64 / (1024.0 * 1024.0),
        );
    }
}

#[cfg(not(any(debug_assertions, feature = "mem-telemetry")))]
mod inner {
    use std::time::Duration;

    #[inline(always)]
    pub fn set_word_cache_pages(_count: usize) {}
    #[inline(always)]
    pub fn set_active_engine_pages(_count: usize) {}
    #[inline(always)]
    pub fn record_cancelled() {}
    #[inline(always)]
    pub fn record_preview_render(_duration: Duration) {}
    #[inline(always)]
    pub fn record_page_render(_duration: Duration) {}
    #[inline(always)]
    pub fn record_session_reopen() {}
    #[inline(always)]
    pub fn record_raster_alloc(
        _page_index: usize,
        _full_w: i32,
        _full_h: i32,
        _tile_w: i32,
        _tile_h: i32,
        _clipped: bool,
        _byte_len: usize,
    ) {
    }
    #[inline(always)]
    pub fn log_snapshot(_tag: &str) {}
}

#[allow(unused_imports)]
pub use inner::*;
