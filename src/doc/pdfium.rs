//! Zero-copy PDFium rendering over memory-mapped PDF files (`memmap2`).
//!
//! Dynamically loads `libpdfium.so` or LibreOffice's `libpdfiumlo.so`, opens
//! documents through `FPDF_LoadMemDocument64` without copying the file into a
//! heap `Vec<u8>`, and rasterizes directly into caller-owned BGRA buffers that
//! move straight into `gpui::RenderImage` with zero channel conversion or PNG
//! round-trips.

use super::{LinkTarget, PageLink, PageRect, PageWord, TocItem};
use std::collections::HashSet;
use std::ffi::{c_char, c_int, c_ulong, c_void};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use gpui::RenderImage;
use image::{Frame, ImageBuffer, Rgba};
use libloading::Library;
use memmap2::Mmap;
use smallvec::smallvec;

type FpdfDocument = *mut c_void;
type FpdfPage = *mut c_void;
type FpdfBitmap = *mut c_void;
type FpdfBookmark = *mut c_void;
type FpdfDest = *mut c_void;
type FpdfAction = *mut c_void;
type FpdfLink = *mut c_void;
type FpdfTextPage = *mut c_void;
type FpdfDword = u32;

/// Lightweight geometry metadata extracted once per page when opening a document.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PageMetrics {
    pub width_pt: f32,
    pub height_pt: f32,
    pub rotation: u8,
}

impl PageMetrics {
    pub const fn uniform(aspect: f32) -> Self {
        let w = 595.0f32;
        let h = if aspect > 0.01 { w * aspect } else { 842.0 };
        Self {
            width_pt: w,
            height_pt: h,
            rotation: 0,
        }
    }

    pub fn aspect(&self) -> f32 {
        if self.width_pt > 0.01 && self.height_pt > 0.01 {
            self.height_pt / self.width_pt
        } else {
            842.0 / 595.0
        }
    }
}

#[repr(C)]
#[derive(Default)]
struct FsRectF {
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
}

#[repr(C)]
#[derive(Default)]
struct FsSizeF {
    width: f32,
    height: f32,
}

#[repr(C)]
struct IfSdkPause {
    version: c_int,
    need_to_pause_now: Option<unsafe extern "C" fn(*mut IfSdkPause) -> c_int>,
    user: *mut c_void,
}

unsafe extern "C" fn pdfium_need_to_pause_now(pause: *mut IfSdkPause) -> c_int {
    if pause.is_null() {
        return 0;
    }
    let user = unsafe { (*pause).user };
    if user.is_null() {
        return 0;
    }
    let flag = unsafe { &*(user as *const AtomicBool) };
    c_int::from(flag.load(Ordering::Relaxed))
}

const FPDF_RENDER_READY: c_int = 0;
const FPDF_RENDER_TOBECONTINUED: c_int = 1;

const PDFACTION_URI: c_ulong = 3;
const MAX_URI_LEN: c_ulong = 64 * 1024;

const FPDF_BITMAP_BGRA: c_int = 4;
const FPDF_ANNOT: c_int = 0x01;
const FPDF_LCD_TEXT: c_int = 0x02;
#[cfg(unix)]
const MMAP_TRIM_MIN_BYTES: usize = 4 * 1024 * 1024;
const PAGES_PER_MMAP_TRIM: usize = 8;
const UNIQUE_PAGES_PER_SESSION_REOPEN: usize = 20;
const SESSION_REOPEN_MIN_PAGES: usize = 40;

static ACTIVE_PDFIUM_PAGES: AtomicUsize = AtomicUsize::new(0);

const POOL_TILE_BYTES: usize = 256 * 256 * 4;
const MAX_POOLED_TILE_BUFFERS: usize = 8;

static TILE_BUFFER_POOL: OnceLock<Mutex<Vec<Vec<u8>>>> = OnceLock::new();

fn take_render_buffer(byte_len: usize) -> Vec<u8> {
    if byte_len <= POOL_TILE_BYTES
        && let Some(pool) = TILE_BUFFER_POOL.get()
        && let Ok(mut bufs) = pool.lock()
        && let Some(mut buf) = bufs.pop()
    {
        if buf.len() != byte_len {
            buf.resize(byte_len, 0);
        }
        return buf;
    }
    vec![0u8; byte_len]
}

fn return_render_buffer(mut buf: Vec<u8>) {
    if buf.capacity() >= POOL_TILE_BYTES && buf.capacity() <= POOL_TILE_BYTES * 2 {
        buf.clear();
        let pool = TILE_BUFFER_POOL.get_or_init(|| Mutex::new(Vec::with_capacity(MAX_POOLED_TILE_BUFFERS)));
        if let Ok(mut bufs) = pool.lock()
            && bufs.len() < MAX_POOLED_TILE_BUFFERS
        {
            bufs.push(buf);
        }
    }
}

struct PdfiumApi {
    _lib: Library,
    init_library: unsafe extern "C" fn(),
    load_mem_document64: unsafe extern "C" fn(*const c_void, usize, *const c_char) -> FpdfDocument,
    close_document: unsafe extern "C" fn(FpdfDocument),
    get_page_count: unsafe extern "C" fn(FpdfDocument) -> c_int,
    load_page: unsafe extern "C" fn(FpdfDocument, c_int) -> FpdfPage,
    close_page: unsafe extern "C" fn(FpdfPage),
    get_page_width_f: unsafe extern "C" fn(FpdfPage) -> f32,
    get_page_height_f: unsafe extern "C" fn(FpdfPage) -> f32,
    bitmap_create_ex: unsafe extern "C" fn(c_int, c_int, c_int, *mut c_void, c_int) -> FpdfBitmap,
    bitmap_fill_rect: unsafe extern "C" fn(FpdfBitmap, c_int, c_int, c_int, c_int, FpdfDword),
    bitmap_destroy: unsafe extern "C" fn(FpdfBitmap),
    render_page_bitmap:
        unsafe extern "C" fn(FpdfBitmap, FpdfPage, c_int, c_int, c_int, c_int, c_int, c_int),
    render_page_bitmap_start: Option<
        unsafe extern "C" fn(
            FpdfBitmap,
            FpdfPage,
            c_int,
            c_int,
            c_int,
            c_int,
            c_int,
            c_int,
            *mut IfSdkPause,
        ) -> c_int,
    >,
    render_page_continue: Option<unsafe extern "C" fn(FpdfPage, *mut IfSdkPause) -> c_int>,
    render_page_close: Option<unsafe extern "C" fn(FpdfPage)>,
    get_page_size_by_index_f:
        Option<unsafe extern "C" fn(FpdfDocument, c_int, *mut FsSizeF) -> c_int>,
    page_get_rotation: Option<unsafe extern "C" fn(FpdfPage) -> c_int>,
    get_meta_text:
        Option<unsafe extern "C" fn(FpdfDocument, *const c_char, *mut c_void, c_ulong) -> c_ulong>,
    bookmark_get_first_child:
        Option<unsafe extern "C" fn(FpdfDocument, FpdfBookmark) -> FpdfBookmark>,
    bookmark_get_next_sibling:
        Option<unsafe extern "C" fn(FpdfDocument, FpdfBookmark) -> FpdfBookmark>,
    bookmark_get_title: Option<unsafe extern "C" fn(FpdfBookmark, *mut c_void, c_ulong) -> c_ulong>,
    bookmark_get_dest: Option<unsafe extern "C" fn(FpdfDocument, FpdfBookmark) -> FpdfDest>,
    bookmark_get_action: Option<unsafe extern "C" fn(FpdfBookmark) -> FpdfAction>,
    action_get_dest: Option<unsafe extern "C" fn(FpdfDocument, FpdfAction) -> FpdfDest>,
    dest_get_dest_page_index: Option<unsafe extern "C" fn(FpdfDocument, FpdfDest) -> c_int>,
    link_enumerate: Option<unsafe extern "C" fn(FpdfPage, *mut c_int, *mut FpdfLink) -> c_int>,
    link_get_annot_rect: Option<unsafe extern "C" fn(FpdfLink, *mut FsRectF) -> c_int>,
    link_get_dest: Option<unsafe extern "C" fn(FpdfDocument, FpdfLink) -> FpdfDest>,
    link_get_action: Option<unsafe extern "C" fn(FpdfLink) -> FpdfAction>,
    action_get_type: Option<unsafe extern "C" fn(FpdfAction) -> c_ulong>,
    action_get_uri_path:
        Option<unsafe extern "C" fn(FpdfDocument, FpdfAction, *mut c_void, c_ulong) -> c_ulong>,
    text_load_page: Option<unsafe extern "C" fn(FpdfPage) -> FpdfTextPage>,
    text_close_page: Option<unsafe extern "C" fn(FpdfTextPage)>,
    text_count_chars: Option<unsafe extern "C" fn(FpdfTextPage) -> c_int>,
    text_get_unicode: Option<unsafe extern "C" fn(FpdfTextPage, c_int) -> u32>,
    text_get_char_box: Option<
        unsafe extern "C" fn(FpdfTextPage, c_int, *mut f64, *mut f64, *mut f64, *mut f64) -> c_int,
    >,
    page_to_device: Option<
        unsafe extern "C" fn(
            FpdfPage,
            c_int,
            c_int,
            c_int,
            c_int,
            c_int,
            f64,
            f64,
            *mut c_int,
            *mut c_int,
        ) -> c_int,
    >,
}

// SAFETY: Every call into PDFium FFI is serialized via `PDFIUM_LOCK`.
unsafe impl Send for PdfiumApi {}
unsafe impl Sync for PdfiumApi {}

static PDFIUM: OnceLock<Result<PdfiumApi, String>> = OnceLock::new();
static PDFIUM_LOCK: Mutex<()> = Mutex::new(());

fn candidate_library_paths() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Some(env_path) = std::env::var_os("PDFIUM_LIB_PATH") {
        paths.push(PathBuf::from(env_path));
    }
    #[cfg(target_os = "windows")]
    {
        if let Ok(exe) = std::env::current_exe()
            && let Some(dir) = exe.parent()
        {
            paths.push(dir.join("pdfium.dll"));
            paths.push(dir.join("pdfiumlo.dll"));
        }
        paths.extend([PathBuf::from("pdfium.dll"), PathBuf::from("pdfiumlo.dll")]);
        for env_key in ["ProgramFiles", "ProgramFiles(x86)"] {
            if let Some(base) = std::env::var_os(env_key) {
                let lo_dir = PathBuf::from(base).join("LibreOffice").join("program");
                paths.push(lo_dir.join("pdfiumlo.dll"));
                paths.push(lo_dir.join("pdfium.dll"));
            }
        }
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            let lo_dir = PathBuf::from(local)
                .join("Programs")
                .join("LibreOffice")
                .join("program");
            paths.push(lo_dir.join("pdfiumlo.dll"));
            paths.push(lo_dir.join("pdfium.dll"));
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        if let Ok(exe) = std::env::current_exe()
            && let Some(dir) = exe.parent()
        {
            paths.push(dir.join("libpdfium.so"));
        }
        paths.extend([
            PathBuf::from("libpdfium.so"),
            PathBuf::from("/usr/lib/libpdfium.so"),
            PathBuf::from("/usr/local/lib/libpdfium.so"),
            PathBuf::from("/usr/lib/libreoffice/program/libpdfiumlo.so"),
            PathBuf::from("/usr/lib64/libreoffice/program/libpdfiumlo.so"),
            PathBuf::from("/opt/libreoffice/program/libpdfiumlo.so"),
        ]);
    }
    paths
}

fn load_api() -> Result<&'static PdfiumApi, String> {
    PDFIUM
        .get_or_init(|| unsafe {
            let mut last_err = String::from("PDFium library not found");
            for path in candidate_library_paths() {
                if !path.is_absolute() || path.exists() {
                    match Library::new(&path) {
                        Ok(lib) => {
                            let api = PdfiumApi {
                                init_library: *lib
                                    .get::<unsafe extern "C" fn()>(b"FPDF_InitLibrary\0")
                                    .map_err(|e| e.to_string())?,
                                load_mem_document64: *lib
                                    .get::<unsafe extern "C" fn(
                                        *const c_void,
                                        usize,
                                        *const c_char,
                                    )
                                        -> FpdfDocument>(
                                        b"FPDF_LoadMemDocument64\0"
                                    )
                                    .map_err(|e| e.to_string())?,
                                close_document: *lib
                                    .get::<unsafe extern "C" fn(FpdfDocument)>(
                                        b"FPDF_CloseDocument\0",
                                    )
                                    .map_err(|e| e.to_string())?,
                                get_page_count: *lib
                                    .get::<unsafe extern "C" fn(FpdfDocument) -> c_int>(
                                        b"FPDF_GetPageCount\0",
                                    )
                                    .map_err(|e| e.to_string())?,
                                load_page: *lib
                                    .get::<unsafe extern "C" fn(FpdfDocument, c_int) -> FpdfPage>(
                                        b"FPDF_LoadPage\0",
                                    )
                                    .map_err(|e| e.to_string())?,
                                close_page: *lib
                                    .get::<unsafe extern "C" fn(FpdfPage)>(b"FPDF_ClosePage\0")
                                    .map_err(|e| e.to_string())?,
                                get_page_width_f: *lib
                                    .get::<unsafe extern "C" fn(FpdfPage) -> f32>(
                                        b"FPDF_GetPageWidthF\0",
                                    )
                                    .map_err(|e| e.to_string())?,
                                get_page_height_f: *lib
                                    .get::<unsafe extern "C" fn(FpdfPage) -> f32>(
                                        b"FPDF_GetPageHeightF\0",
                                    )
                                    .map_err(|e| e.to_string())?,
                                bitmap_create_ex: *lib
                                    .get::<unsafe extern "C" fn(
                                        c_int,
                                        c_int,
                                        c_int,
                                        *mut c_void,
                                        c_int,
                                    )
                                        -> FpdfBitmap>(
                                        b"FPDFBitmap_CreateEx\0"
                                    )
                                    .map_err(|e| e.to_string())?,
                                bitmap_fill_rect: *lib
                                    .get::<unsafe extern "C" fn(
                                        FpdfBitmap,
                                        c_int,
                                        c_int,
                                        c_int,
                                        c_int,
                                        FpdfDword,
                                    )>(b"FPDFBitmap_FillRect\0")
                                    .map_err(|e| e.to_string())?,
                                bitmap_destroy: *lib
                                    .get::<unsafe extern "C" fn(FpdfBitmap)>(
                                        b"FPDFBitmap_Destroy\0",
                                    )
                                    .map_err(|e| e.to_string())?,
                                render_page_bitmap: *lib
                                    .get::<unsafe extern "C" fn(
                                        FpdfBitmap,
                                        FpdfPage,
                                        c_int,
                                        c_int,
                                        c_int,
                                        c_int,
                                        c_int,
                                        c_int,
                                    )>(
                                        b"FPDF_RenderPageBitmap\0"
                                    )
                                    .map_err(|e| e.to_string())?,
                                render_page_bitmap_start: lib
                                    .get::<unsafe extern "C" fn(
                                        FpdfBitmap,
                                        FpdfPage,
                                        c_int,
                                        c_int,
                                        c_int,
                                        c_int,
                                        c_int,
                                        c_int,
                                        *mut IfSdkPause,
                                    ) -> c_int>(
                                        b"FPDF_RenderPageBitmap_Start\0"
                                    )
                                    .ok()
                                    .map(|sym| *sym),
                                render_page_continue: lib
                                    .get::<unsafe extern "C" fn(FpdfPage, *mut IfSdkPause) -> c_int>(
                                        b"FPDF_RenderPage_Continue\0",
                                    )
                                    .ok()
                                    .map(|sym| *sym),
                                render_page_close: lib
                                    .get::<unsafe extern "C" fn(FpdfPage)>(
                                        b"FPDF_RenderPage_Close\0",
                                    )
                                    .ok()
                                    .map(|sym| *sym),
                                get_page_size_by_index_f: lib
                                    .get::<unsafe extern "C" fn(
                                        FpdfDocument,
                                        c_int,
                                        *mut FsSizeF,
                                    ) -> c_int>(
                                        b"FPDF_GetPageSizeByIndexF\0"
                                    )
                                    .ok()
                                    .map(|sym| *sym),
                                page_get_rotation: lib
                                    .get::<unsafe extern "C" fn(FpdfPage) -> c_int>(
                                        b"FPDFPage_GetRotation\0",
                                    )
                                    .ok()
                                    .map(|sym| *sym),
                                get_meta_text: lib
                                    .get::<unsafe extern "C" fn(
                                        FpdfDocument,
                                        *const c_char,
                                        *mut c_void,
                                        c_ulong,
                                    ) -> c_ulong>(
                                        b"FPDF_GetMetaText\0"
                                    )
                                    .ok()
                                    .map(|sym| *sym),
                                bookmark_get_first_child: lib
                                    .get::<unsafe extern "C" fn(
                                        FpdfDocument,
                                        FpdfBookmark,
                                    ) -> FpdfBookmark>(
                                        b"FPDFBookmark_GetFirstChild\0",
                                    )
                                    .ok()
                                    .map(|sym| *sym),
                                bookmark_get_next_sibling: lib
                                    .get::<unsafe extern "C" fn(
                                        FpdfDocument,
                                        FpdfBookmark,
                                    ) -> FpdfBookmark>(
                                        b"FPDFBookmark_GetNextSibling\0",
                                    )
                                    .ok()
                                    .map(|sym| *sym),
                                bookmark_get_title: lib
                                    .get::<unsafe extern "C" fn(
                                        FpdfBookmark,
                                        *mut c_void,
                                        c_ulong,
                                    ) -> c_ulong>(
                                        b"FPDFBookmark_GetTitle\0"
                                    )
                                    .ok()
                                    .map(|sym| *sym),
                                bookmark_get_dest: lib
                                    .get::<unsafe extern "C" fn(
                                        FpdfDocument,
                                        FpdfBookmark,
                                    ) -> FpdfDest>(
                                        b"FPDFBookmark_GetDest\0",
                                    )
                                    .ok()
                                    .map(|sym| *sym),
                                bookmark_get_action: lib
                                    .get::<unsafe extern "C" fn(FpdfBookmark) -> FpdfAction>(
                                        b"FPDFBookmark_GetAction\0",
                                    )
                                    .ok()
                                    .map(|sym| *sym),
                                action_get_dest: lib
                                    .get::<unsafe extern "C" fn(
                                        FpdfDocument,
                                        FpdfAction,
                                    ) -> FpdfDest>(
                                        b"FPDFAction_GetDest\0",
                                    )
                                    .ok()
                                    .map(|sym| *sym),
                                dest_get_dest_page_index: lib
                                    .get::<unsafe extern "C" fn(FpdfDocument, FpdfDest) -> c_int>(
                                        b"FPDFDest_GetDestPageIndex\0",
                                    )
                                    .ok()
                                    .map(|sym| *sym),
                                link_enumerate: lib
                                    .get::<unsafe extern "C" fn(
                                        FpdfPage,
                                        *mut c_int,
                                        *mut FpdfLink,
                                    ) -> c_int>(
                                        b"FPDFLink_Enumerate\0",
                                    )
                                    .ok()
                                    .map(|sym| *sym),
                                link_get_annot_rect: lib
                                    .get::<unsafe extern "C" fn(
                                        FpdfLink,
                                        *mut FsRectF,
                                    ) -> c_int>(
                                        b"FPDFLink_GetAnnotRect\0",
                                    )
                                    .ok()
                                    .map(|sym| *sym),
                                link_get_dest: lib
                                    .get::<unsafe extern "C" fn(
                                        FpdfDocument,
                                        FpdfLink,
                                    ) -> FpdfDest>(
                                        b"FPDFLink_GetDest\0",
                                    )
                                    .ok()
                                    .map(|sym| *sym),
                                link_get_action: lib
                                    .get::<unsafe extern "C" fn(FpdfLink) -> FpdfAction>(
                                        b"FPDFLink_GetAction\0",
                                    )
                                    .ok()
                                    .map(|sym| *sym),
                                action_get_type: lib
                                    .get::<unsafe extern "C" fn(FpdfAction) -> c_ulong>(
                                        b"FPDFAction_GetType\0",
                                    )
                                    .ok()
                                    .map(|sym| *sym),
                                action_get_uri_path: lib
                                    .get::<unsafe extern "C" fn(
                                        FpdfDocument,
                                        FpdfAction,
                                        *mut c_void,
                                        c_ulong,
                                    ) -> c_ulong>(
                                        b"FPDFAction_GetURIPath\0",
                                    )
                                    .ok()
                                    .map(|sym| *sym),
                                text_load_page: lib
                                    .get::<unsafe extern "C" fn(FpdfPage) -> FpdfTextPage>(
                                        b"FPDFText_LoadPage\0",
                                    )
                                    .ok()
                                    .map(|sym| *sym),
                                text_close_page: lib
                                    .get::<unsafe extern "C" fn(FpdfTextPage)>(
                                        b"FPDFText_ClosePage\0",
                                    )
                                    .ok()
                                    .map(|sym| *sym),
                                text_count_chars: lib
                                    .get::<unsafe extern "C" fn(FpdfTextPage) -> c_int>(
                                        b"FPDFText_CountChars\0",
                                    )
                                    .ok()
                                    .map(|sym| *sym),
                                text_get_unicode: lib
                                    .get::<unsafe extern "C" fn(FpdfTextPage, c_int) -> u32>(
                                        b"FPDFText_GetUnicode\0",
                                    )
                                    .ok()
                                    .map(|sym| *sym),
                                text_get_char_box: lib
                                    .get::<unsafe extern "C" fn(
                                        FpdfTextPage,
                                        c_int,
                                        *mut f64,
                                        *mut f64,
                                        *mut f64,
                                        *mut f64,
                                    ) -> c_int>(
                                        b"FPDFText_GetCharBox\0",
                                    )
                                    .ok()
                                    .map(|sym| *sym),
                                page_to_device: lib
                                    .get::<unsafe extern "C" fn(
                                        FpdfPage,
                                        c_int,
                                        c_int,
                                        c_int,
                                        c_int,
                                        c_int,
                                        f64,
                                        f64,
                                        *mut c_int,
                                        *mut c_int,
                                    ) -> c_int>(
                                        b"FPDF_PageToDevice\0",
                                    )
                                    .ok()
                                    .map(|sym| *sym),
                                _lib: lib,
                            };
                            let _guard = PDFIUM_LOCK.lock().ok();
                            (api.init_library)();
                            return Ok(api);
                        }
                        Err(err) => last_err = err.to_string(),
                    }
                }
            }
            Err(last_err)
        })
        .as_ref()
        .map_err(Clone::clone)
}

/// Memory-mapped PDFium document handle kept open while the reader displays the document.
pub struct PdfSession {
    inner: Mutex<PdfSessionInner>,
    page_count: usize,
    aspect: f32,
    page_metrics: Vec<PageMetrics>,
}

impl std::fmt::Debug for PdfSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PdfSession")
            .field("page_count", &self.page_count)
            .field("aspect", &self.aspect)
            .finish()
    }
}

struct PdfSessionInner {
    // Field order matters: `doc` is closed in Drop before `_mmap` and `_file` are unmapped.
    doc: FpdfDocument,
    _mmap: Mmap,
    _file: File,
    pages_since_trim: HashSet<usize>,
    pages_since_reopen: HashSet<usize>,
}

// SAFETY: Access is guarded by `PdfSession::inner` and `PDFIUM_LOCK`.
unsafe impl Send for PdfSessionInner {}
unsafe impl Sync for PdfSessionInner {}

impl Drop for PdfSessionInner {
    fn drop(&mut self) {
        if !self.doc.is_null() {
            if let Some(Ok(api)) = PDFIUM.get() {
                let _guard = PDFIUM_LOCK.lock().ok();
                unsafe { (api.close_document)(self.doc) };
            }
            self.doc = std::ptr::null_mut();
            crate::app::trim_allocator_heap();
        }
    }
}

impl PdfSessionInner {
    fn trim_mmap_rss(&self) {
        #[cfg(unix)]
        if self._mmap.len() >= MMAP_TRIM_MIN_BYTES {
            // SAFETY: No Rust `&[u8]` slice borrows `_mmap`, and `PdfSession::inner`
            // guarantees PDFium is not actively dereferencing `_mmap` during this call.
            // Because `_mmap` is a read-only file mapping, future reads transparently
            // repopulate clean pages from disk without changing observable contents.
            let _ = unsafe {
                self._mmap
                    .unchecked_advise(memmap2::UncheckedAdvice::DontNeed)
            };
        }
    }
}

impl PdfSession {
    /// Opens a PDF via OS `mmap` without copying the file contents into a heap `Vec<u8>`.
    pub fn open(path: &Path) -> Result<Arc<Self>, String> {
        let api = load_api()?;
        let file = File::open(path).map_err(|err| format!("Не удалось открыть PDF: {err}"))?;
        // SAFETY: Read-only mapping kept alive by `PdfSessionInner` until after `FPDF_CloseDocument`.
        let mmap =
            unsafe { Mmap::map(&file) }.map_err(|err| format!("Не удалось mmap PDF: {err}"))?;
        if mmap.is_empty() {
            return Err("PDF-файл пуст".to_string());
        }
        #[cfg(unix)]
        {
            let _ = mmap.advise(memmap2::Advice::Random);
        }

        let _guard = PDFIUM_LOCK
            .lock()
            .map_err(|_| "PDFium lock poisoned".to_string())?;
        let doc = unsafe {
            (api.load_mem_document64)(mmap.as_ptr().cast::<c_void>(), mmap.len(), std::ptr::null())
        };
        if doc.is_null() {
            return Err("PDFium не смог открыть документ".to_string());
        }
        let page_count = unsafe { (api.get_page_count)(doc) };
        if page_count <= 0 {
            unsafe { (api.close_document)(doc) };
            return Err("В PDF нет страниц".to_string());
        }
        let page_count_usize = page_count as usize;
        let mut page_metrics = Vec::with_capacity(page_count_usize);
        if let Some(get_size) = api.get_page_size_by_index_f {
            for idx in 0..page_count {
                let mut sz = FsSizeF::default();
                let ok = unsafe { get_size(doc, idx, &mut sz) };
                if ok != 0 && sz.width > 0.01 && sz.height > 0.01 {
                    page_metrics.push(PageMetrics {
                        width_pt: sz.width,
                        height_pt: sz.height,
                        rotation: 0,
                    });
                } else {
                    page_metrics.push(PageMetrics::uniform(842.0 / 595.0));
                }
            }
        } else {
            let page0 = unsafe { (api.load_page)(doc, 0) };
            let metric0 = if !page0.is_null() {
                let w = unsafe { (api.get_page_width_f)(page0) };
                let h = unsafe { (api.get_page_height_f)(page0) };
                let rot = api
                    .page_get_rotation
                    .map_or(0, |f| (unsafe { f(page0) }.clamp(0, 3)) as u8);
                unsafe { (api.close_page)(page0) };
                if w > 0.01 && h > 0.01 {
                    PageMetrics {
                        width_pt: w,
                        height_pt: h,
                        rotation: rot,
                    }
                } else {
                    PageMetrics::uniform(842.0 / 595.0)
                }
            } else {
                PageMetrics::uniform(842.0 / 595.0)
            };
            page_metrics.resize(page_count_usize, metric0);
        }
        // Use the median/dominant page aspect (page 1 if present on books with small covers).
        let ref_metric = page_metrics
            .get(1)
            .or_else(|| page_metrics.first())
            .copied()
            .unwrap_or_else(|| PageMetrics::uniform(842.0 / 595.0));
        let aspect = ref_metric.aspect();

        Ok(Arc::new(Self {
            inner: Mutex::new(PdfSessionInner {
                doc,
                _mmap: mmap,
                _file: file,
                pages_since_trim: HashSet::with_capacity(PAGES_PER_MMAP_TRIM),
                pages_since_reopen: HashSet::with_capacity(UNIQUE_PAGES_PER_SESSION_REOPEN),
            }),
            page_count: page_count_usize,
            aspect,
            page_metrics,
        }))
    }

    #[allow(dead_code)]
    pub fn page_count(&self) -> usize {
        self.page_count
    }

    #[allow(dead_code)]
    pub fn aspect(&self) -> f32 {
        self.aspect
    }

    pub fn page_metrics(&self) -> &[PageMetrics] {
        &self.page_metrics
    }

    #[allow(dead_code)]
    pub fn active_pages() -> usize {
        ACTIVE_PDFIUM_PAGES.load(Ordering::Relaxed)
    }

    /// Zero-copy rasterization of either a full page or a clipped tile `(left, top, right, bottom)`
    /// straight into a BGRA `gpui::RenderImage` buffer.
    #[allow(dead_code)]
    pub fn render_region(
        &self,
        page_index: usize,
        full_w: i32,
        full_h: i32,
        clip_rect: Option<(i32, i32, i32, i32)>,
    ) -> Result<Arc<RenderImage>, String> {
        self.render_region_with_options(page_index, full_w, full_h, clip_rect, true)
    }

    /// Zero-copy rasterization with configurable subpixel LCD anti-aliasing (`lcd_text`).
    /// Disabling `lcd_text` when supersampling (`2x -> 1x`) avoids subpixel color fringing.
    pub fn render_region_with_options(
        &self,
        page_index: usize,
        full_w: i32,
        full_h: i32,
        clip_rect: Option<(i32, i32, i32, i32)>,
        lcd_text: bool,
    ) -> Result<Arc<RenderImage>, String> {
        self.render_region_cancellable(page_index, full_w, full_h, clip_rect, lcd_text, None)?
            .ok_or_else(|| "Рендер страницы PDF отменён".to_string())
    }

    /// Cooperative cancellable rasterization via `FPDF_RenderPageBitmap_Start` + `IFSDK_PAUSE`.
    /// Returns `Ok(None)` immediately when `cancel` becomes `true`.
    pub fn render_region_cancellable(
        &self,
        page_index: usize,
        full_w: i32,
        full_h: i32,
        clip_rect: Option<(i32, i32, i32, i32)>,
        lcd_text: bool,
        cancel: Option<&AtomicBool>,
    ) -> Result<Option<Arc<RenderImage>>, String> {
        if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
            crate::telemetry::record_cancelled();
            return Ok(None);
        }
        let api = load_api()?;
        let full_w = full_w.max(1);
        let full_h = full_h.max(1);
        let (left, top, right, bottom) = clip_rect.unwrap_or((0, 0, full_w, full_h));
        let left = left.clamp(0, full_w.saturating_sub(1));
        let top = top.clamp(0, full_h.saturating_sub(1));
        let right = right.clamp(left + 1, full_w);
        let bottom = bottom.clamp(top + 1, full_h);
        let tile_w = right - left;
        let tile_h = bottom - top;
        let stride = tile_w
            .checked_mul(4)
            .ok_or_else(|| "Переполнение шага строки изображения".to_string())?;
        let byte_len = (stride as usize)
            .checked_mul(tile_h as usize)
            .ok_or_else(|| "Переполнение размера буфера изображения".to_string())?;
        crate::telemetry::record_raster_alloc(
            page_index,
            full_w,
            full_h,
            tile_w,
            tile_h,
            clip_rect.is_some(),
            byte_len,
        );
        let mut bgra = take_render_buffer(byte_len);
        let flags = if lcd_text {
            FPDF_ANNOT | FPDF_LCD_TEXT
        } else {
            FPDF_ANNOT
        };

        let mut cancelled = false;
        {
            let mut inner = self
                .inner
                .lock()
                .map_err(|_| "PDF session lock poisoned".to_string())?;
            if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
                return_render_buffer(bgra);
                crate::telemetry::record_cancelled();
                return Ok(None);
            }
            let _guard = PDFIUM_LOCK
                .lock()
                .map_err(|_| "PDFium lock poisoned".to_string())?;
            let page = unsafe { (api.load_page)(inner.doc, page_index as c_int) };
            if page.is_null() {
                return Err(format!(
                    "Не удалось загрузить страницу PDF {}",
                    page_index + 1
                ));
            }
            let active = ACTIVE_PDFIUM_PAGES.fetch_add(1, Ordering::Relaxed) + 1;
            crate::telemetry::set_active_engine_pages(active);
            let bitmap = unsafe {
                (api.bitmap_create_ex)(
                    tile_w,
                    tile_h,
                    FPDF_BITMAP_BGRA,
                    bgra.as_mut_ptr().cast::<c_void>(),
                    stride,
                )
            };
            if bitmap.is_null() {
                unsafe { (api.close_page)(page) };
                let active = ACTIVE_PDFIUM_PAGES.fetch_sub(1, Ordering::Relaxed) - 1;
                crate::telemetry::set_active_engine_pages(active);
                return Err("Не удалось выделить PDFium-битмап".to_string());
            }
            unsafe {
                (api.bitmap_fill_rect)(bitmap, 0, 0, tile_w, tile_h, 0xFFFF_FFFF);
                if let (
                    Some(cancel_flag),
                    Some(start_fn),
                    Some(cont_fn),
                    Some(close_fn),
                ) = (
                    cancel,
                    api.render_page_bitmap_start,
                    api.render_page_continue,
                    api.render_page_close,
                ) {
                    let mut pause = IfSdkPause {
                        version: 1,
                        need_to_pause_now: Some(pdfium_need_to_pause_now),
                        user: (cancel_flag as *const AtomicBool).cast_mut().cast::<c_void>(),
                    };
                    let mut status = start_fn(
                        bitmap,
                        page,
                        -left,
                        -top,
                        full_w,
                        full_h,
                        0,
                        flags,
                        &mut pause,
                    );
                    while status == FPDF_RENDER_TOBECONTINUED {
                        if cancel_flag.load(Ordering::Relaxed) {
                            cancelled = true;
                            break;
                        }
                        status = cont_fn(page, &mut pause);
                    }
                    if status != FPDF_RENDER_READY && cancel_flag.load(Ordering::Relaxed) {
                        cancelled = true;
                    }
                    close_fn(page);
                } else {
                    (api.render_page_bitmap)(
                        bitmap,
                        page,
                        -left,
                        -top,
                        full_w,
                        full_h,
                        0,
                        flags,
                    );
                }
                (api.bitmap_destroy)(bitmap);
                (api.close_page)(page);
            }
            let active = ACTIVE_PDFIUM_PAGES.fetch_sub(1, Ordering::Relaxed) - 1;
            crate::telemetry::set_active_engine_pages(active);

            inner.pages_since_trim.insert(page_index);
            inner.pages_since_reopen.insert(page_index);
            if inner.pages_since_reopen.len() >= UNIQUE_PAGES_PER_SESSION_REOPEN
                && self.page_count >= SESSION_REOPEN_MIN_PAGES
            {
                inner.pages_since_reopen.clear();
                inner.pages_since_trim.clear();
                // Reopen on the read-only mmap to flush PDFium's internal C++ object/font caches.
                let reopened = unsafe {
                    (api.load_mem_document64)(
                        inner._mmap.as_ptr().cast::<c_void>(),
                        inner._mmap.len(),
                        std::ptr::null(),
                    )
                };
                if !reopened.is_null() {
                    let old = inner.doc;
                    inner.doc = reopened;
                    unsafe { (api.close_document)(old) };
                    inner.trim_mmap_rss();
                    crate::app::trim_allocator_heap();
                    crate::telemetry::record_session_reopen();
                }
            } else if inner.pages_since_trim.len() >= PAGES_PER_MMAP_TRIM {
                inner.pages_since_trim.clear();
                inner.trim_mmap_rss();
            }
        }

        if cancelled {
            return_render_buffer(bgra);
            crate::telemetry::record_cancelled();
            return Ok(None);
        }
        bgra_bytes_to_render_image(tile_w as u32, tile_h as u32, bgra).map(Some)
    }
}

impl PdfSession {
    /// Renders page 0 into a bounded PNG cover file using PDFium when `pdftoppm` is absent.
    pub fn render_cover_png(&self, max_dim: u32, out: &Path) -> Result<(), String> {
        let aspect = if self.aspect > 0.01 {
            self.aspect
        } else {
            842.0 / 595.0
        };
        let (w, h) = if aspect >= 1.0 {
            let h = max_dim.max(1);
            let w = ((h as f32 / aspect).round() as u32).max(1);
            (w, h)
        } else {
            let w = max_dim.max(1);
            let h = ((w as f32 * aspect).round() as u32).max(1);
            (w, h)
        };
        let img = self.render_region_with_options(0, w as i32, h as i32, None, false)?;
        let mut rgba = img
            .as_bytes(0)
            .ok_or_else(|| "Пустой буфер обложки PDFium".to_string())?
            .to_vec();
        for px in rgba.as_chunks_mut::<4>().0 {
            px.swap(0, 2);
        }
        let tmp = out.with_extension(format!("{}.tmp", super::temp_suffix()));
        let result = (|| -> Result<(), String> {
            image::save_buffer_with_format(
                &tmp,
                &rgba,
                w,
                h,
                image::ColorType::Rgba8,
                image::ImageFormat::Png,
            )
            .map_err(|err| format!("Не удалось сохранить обложку PDF: {err}"))?;
            std::fs::rename(&tmp, out)
                .map_err(|err| format!("Не удалось сохранить обложку PDF: {err}"))?;
            Ok(())
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        result
    }
}

fn decode_utf16_le(bytes: &[u8]) -> Option<String> {
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .take_while(|&ch| ch != 0)
        .collect();
    let text = String::from_utf16_lossy(&units);
    let mut collapsed = String::with_capacity(text.len());
    for word in text.split_whitespace() {
        if !collapsed.is_empty() {
            collapsed.push(' ');
        }
        collapsed.push_str(word);
    }
    (!collapsed.is_empty()).then_some(collapsed)
}

#[derive(Clone, Debug)]
struct PdfiumBookmarkNode {
    title: String,
    page: Option<usize>,
    children: Vec<PdfiumBookmarkNode>,
}

fn first_bookmark_descendant_page(nodes: &[PdfiumBookmarkNode]) -> Option<usize> {
    for node in nodes {
        if let Some(page) = node.page {
            return Some(page);
        }
        if let Some(page) = first_bookmark_descendant_page(&node.children) {
            return Some(page);
        }
    }
    None
}

fn flatten_pdfium_bookmarks(nodes: &[PdfiumBookmarkNode], level: u8, out: &mut Vec<TocItem>) {
    for node in nodes {
        let page = node
            .page
            .or_else(|| first_bookmark_descendant_page(&node.children));
        let next_level = if !node.title.is_empty()
            && let Some(page) = page
        {
            out.push(TocItem {
                title: node.title.clone(),
                level: level.clamp(1, 6),
                section: page,
            });
            (level + 1).min(6)
        } else {
            level
        };
        flatten_pdfium_bookmarks(&node.children, next_level, out);
    }
}

impl PdfSession {
    /// Reads `"Title"` and `"Author"` document metadata via `FPDF_GetMetaText`.
    pub fn metadata(&self) -> (Option<String>, Option<String>) {
        let Ok(api) = load_api() else {
            return (None, None);
        };
        let Some(get_meta_text) = api.get_meta_text else {
            return (None, None);
        };
        let Ok(inner) = self.inner.lock() else {
            return (None, None);
        };
        let Ok(_guard) = PDFIUM_LOCK.lock() else {
            return (None, None);
        };
        let read_tag = |tag: &[u8]| -> Option<String> {
            let needed =
                unsafe { get_meta_text(inner.doc, tag.as_ptr().cast(), std::ptr::null_mut(), 0) };
            if needed <= 2 {
                return None;
            }
            let mut buf = vec![0u8; needed as usize];
            let written = unsafe {
                get_meta_text(
                    inner.doc,
                    tag.as_ptr().cast(),
                    buf.as_mut_ptr().cast(),
                    needed,
                )
            };
            let len = (written as usize).min(buf.len());
            decode_utf16_le(&buf[..len])
        };
        (read_tag(b"Title\0"), read_tag(b"Author\0"))
    }

    /// Extracts the nested PDF bookmark tree (outline) via PDFium.
    pub fn extract_outline(&self) -> Vec<TocItem> {
        let Ok(api) = load_api() else {
            return Vec::new();
        };
        let (
            Some(get_first_child),
            Some(get_next_sibling),
            Some(get_title),
            Some(get_dest),
            Some(dest_page_index),
        ) = (
            api.bookmark_get_first_child,
            api.bookmark_get_next_sibling,
            api.bookmark_get_title,
            api.bookmark_get_dest,
            api.dest_get_dest_page_index,
        )
        else {
            return Vec::new();
        };
        let Ok(inner) = self.inner.lock() else {
            return Vec::new();
        };
        let Ok(_guard) = PDFIUM_LOCK.lock() else {
            return Vec::new();
        };

        let mut remaining_nodes = 10_000usize;
        #[allow(clippy::too_many_arguments)]
        fn collect_siblings(
            doc: FpdfDocument,
            mut current: FpdfBookmark,
            depth: usize,
            page_count: usize,
            remaining: &mut usize,
            get_first_child: unsafe extern "C" fn(FpdfDocument, FpdfBookmark) -> FpdfBookmark,
            get_next_sibling: unsafe extern "C" fn(FpdfDocument, FpdfBookmark) -> FpdfBookmark,
            get_title: unsafe extern "C" fn(FpdfBookmark, *mut c_void, c_ulong) -> c_ulong,
            get_dest: unsafe extern "C" fn(FpdfDocument, FpdfBookmark) -> FpdfDest,
            get_action: Option<unsafe extern "C" fn(FpdfBookmark) -> FpdfAction>,
            action_get_dest: Option<unsafe extern "C" fn(FpdfDocument, FpdfAction) -> FpdfDest>,
            dest_page_index: unsafe extern "C" fn(FpdfDocument, FpdfDest) -> c_int,
        ) -> Vec<PdfiumBookmarkNode> {
            if depth > 16 || *remaining == 0 || page_count == 0 {
                return Vec::new();
            }
            let mut nodes = Vec::new();
            while !current.is_null() && *remaining > 0 {
                *remaining -= 1;
                let title_len = unsafe { get_title(current, std::ptr::null_mut(), 0) };
                let title = if title_len > 2 {
                    let mut buf = vec![0u8; title_len as usize];
                    let written = unsafe { get_title(current, buf.as_mut_ptr().cast(), title_len) };
                    let len = (written as usize).min(buf.len());
                    decode_utf16_le(&buf[..len]).unwrap_or_default()
                } else {
                    String::new()
                };
                let mut dest = unsafe { get_dest(doc, current) };
                if dest.is_null()
                    && let (Some(get_act), Some(act_dest)) = (get_action, action_get_dest)
                {
                    let action = unsafe { get_act(current) };
                    if !action.is_null() {
                        dest = unsafe { act_dest(doc, action) };
                    }
                }
                let page = if !dest.is_null() {
                    let idx = unsafe { dest_page_index(doc, dest) };
                    if idx >= 0 && (idx as usize) < page_count {
                        Some(idx as usize)
                    } else {
                        None
                    }
                } else {
                    None
                };
                let first_child = unsafe { get_first_child(doc, current) };
                let children = if !first_child.is_null() {
                    collect_siblings(
                        doc,
                        first_child,
                        depth + 1,
                        page_count,
                        remaining,
                        get_first_child,
                        get_next_sibling,
                        get_title,
                        get_dest,
                        get_action,
                        action_get_dest,
                        dest_page_index,
                    )
                } else {
                    Vec::new()
                };
                nodes.push(PdfiumBookmarkNode {
                    title,
                    page,
                    children,
                });
                current = unsafe { get_next_sibling(doc, current) };
            }
            nodes
        }

        let first = unsafe { get_first_child(inner.doc, std::ptr::null_mut()) };
        if first.is_null() {
            return Vec::new();
        }
        let tree = collect_siblings(
            inner.doc,
            first,
            0,
            self.page_count,
            &mut remaining_nodes,
            get_first_child,
            get_next_sibling,
            get_title,
            get_dest,
            api.bookmark_get_action,
            api.action_get_dest,
            dest_page_index,
        );
        let mut out = Vec::new();
        flatten_pdfium_bookmarks(&tree, 1, &mut out);
        out
    }

    /// Extracts plain searchable text for every page via `FPDFText_*`.
    pub fn extract_text_pages(&self) -> Vec<String> {
        let mut pages = vec![String::new(); self.page_count];
        let Ok(api) = load_api() else {
            return pages;
        };
        let (
            Some(text_load_page),
            Some(text_close_page),
            Some(text_count_chars),
            Some(text_get_unicode),
        ) = (
            api.text_load_page,
            api.text_close_page,
            api.text_count_chars,
            api.text_get_unicode,
        )
        else {
            return pages;
        };
        let Ok(inner) = self.inner.lock() else {
            return pages;
        };
        let Ok(_guard) = PDFIUM_LOCK.lock() else {
            return pages;
        };
        for (page_index, slot) in pages.iter_mut().enumerate() {
            let page = unsafe { (api.load_page)(inner.doc, page_index as c_int) };
            if page.is_null() {
                continue;
            }
            let text_page = unsafe { text_load_page(page) };
            if !text_page.is_null() {
                let count = unsafe { text_count_chars(text_page) };
                if count > 0 {
                    let mut buf = String::with_capacity(count as usize);
                    let mut prev_cr = false;
                    for i in 0..count {
                        let code = unsafe { text_get_unicode(text_page, i) };
                        let Some(ch) = char::from_u32(code) else {
                            continue;
                        };
                        if ch == '\r' {
                            buf.push('\n');
                            prev_cr = true;
                            continue;
                        }
                        if ch == '\n' && prev_cr {
                            prev_cr = false;
                            continue;
                        }
                        prev_cr = false;
                        if ch == '\0' || (ch.is_control() && ch != '\n' && ch != '\t') {
                            continue;
                        }
                        buf.push(ch);
                    }
                    *slot = buf.trim().to_string();
                }
                unsafe { text_close_page(text_page) };
            }
            unsafe { (api.close_page)(page) };
        }
        pages
    }

    /// Extracts normalized word bounding boxes for one page via `FPDFText_*`.
    pub fn page_words(&self, page_index: usize) -> Result<Vec<PageWord>, String> {
        if page_index >= self.page_count {
            return Ok(Vec::new());
        }
        let api = load_api()?;
        let (
            Some(text_load_page),
            Some(text_close_page),
            Some(text_count_chars),
            Some(text_get_unicode),
            Some(text_get_char_box),
        ) = (
            api.text_load_page,
            api.text_close_page,
            api.text_count_chars,
            api.text_get_unicode,
            api.text_get_char_box,
        )
        else {
            return Err("PDFium text extraction API unavailable".to_string());
        };
        let inner = self
            .inner
            .lock()
            .map_err(|_| "PDF session lock poisoned".to_string())?;
        let _guard = PDFIUM_LOCK
            .lock()
            .map_err(|_| "PDFium lock poisoned".to_string())?;
        let page = unsafe { (api.load_page)(inner.doc, page_index as c_int) };
        if page.is_null() {
            return Err(format!(
                "Не удалось загрузить страницу PDF {}",
                page_index + 1
            ));
        }
        let page_w = unsafe { (api.get_page_width_f)(page) }.max(1.0);
        let page_h = unsafe { (api.get_page_height_f)(page) }.max(1.0);
        let text_page = unsafe { text_load_page(page) };
        if text_page.is_null() {
            unsafe { (api.close_page)(page) };
            return Ok(Vec::new());
        }

        let count = unsafe { text_count_chars(text_page) };
        let mut words = Vec::new();
        let mut current_text = String::new();
        let mut word_bounds: Option<(f32, f32, f32, f32)> = None;
        let mut current_line = 1u32;
        let mut current_paragraph = 1u32;
        let mut last_line_y: Option<(f32, f32)> = None; // (top, height)
        let mut saw_newline_since_word = false;
        let mut blank_line_break = false;

        const DEV_SCALE: i32 = 10_000;
        let to_norm_rect = |l: f64, r: f64, b: f64, t: f64| -> (f32, f32, f32, f32) {
            if let Some(page_to_device) = api.page_to_device {
                let (mut dx0, mut dy0, mut dx1, mut dy1) = (0, 0, 0, 0);
                let ok0 = unsafe {
                    page_to_device(
                        page, 0, 0, DEV_SCALE, DEV_SCALE, 0, l, t, &mut dx0, &mut dy0,
                    )
                };
                let ok1 = unsafe {
                    page_to_device(
                        page, 0, 0, DEV_SCALE, DEV_SCALE, 0, r, b, &mut dx1, &mut dy1,
                    )
                };
                if ok0 != 0 && ok1 != 0 {
                    let x0 = (dx0.min(dx1) as f32 / DEV_SCALE as f32).clamp(0.0, 1.0);
                    let x1 = (dx0.max(dx1) as f32 / DEV_SCALE as f32).clamp(0.0, 1.0);
                    let y0 = (dy0.min(dy1) as f32 / DEV_SCALE as f32).clamp(0.0, 1.0);
                    let y1 = (dy0.max(dy1) as f32 / DEV_SCALE as f32).clamp(0.0, 1.0);
                    return (x0, y0, x1, y1);
                }
            }
            let x0 = (l.min(r) as f32 / page_w).clamp(0.0, 1.0);
            let x1 = (l.max(r) as f32 / page_w).clamp(0.0, 1.0);
            let y0 = ((page_h - t.max(b) as f32) / page_h).clamp(0.0, 1.0);
            let y1 = ((page_h - t.min(b) as f32) / page_h).clamp(0.0, 1.0);
            (x0, y0, x1, y1)
        };

        let flush_word = |words: &mut Vec<PageWord>,
                          text: &mut String,
                          bounds: &mut Option<(f32, f32, f32, f32)>,
                          line: u32,
                          paragraph: u32| {
            if !text.is_empty()
                && let Some((x0, y0, x1, y1)) = bounds.take()
            {
                words.push(PageWord {
                    text: std::mem::take(text),
                    rect: PageRect {
                        x: x0,
                        y: y0,
                        w: (x1 - x0).max(0.001),
                        h: (y1 - y0).max(0.002),
                    },
                    line,
                    paragraph,
                });
            } else {
                text.clear();
                *bounds = None;
            }
        };

        let mut newline_run = 0u32;
        let mut prev_char_cr = false;
        for i in 0..count {
            let code = unsafe { text_get_unicode(text_page, i) };
            let Some(ch) = char::from_u32(code) else {
                continue;
            };
            if ch == '\r' || ch == '\n' {
                if ch == '\n' && prev_char_cr {
                    prev_char_cr = false;
                    continue;
                }
                prev_char_cr = ch == '\r';
                flush_word(
                    &mut words,
                    &mut current_text,
                    &mut word_bounds,
                    current_line,
                    current_paragraph,
                );
                newline_run += 1;
                saw_newline_since_word = true;
                if newline_run >= 2 {
                    blank_line_break = true;
                }
                continue;
            }
            prev_char_cr = false;
            // Skip soft-hyphen / zero-width control separators while treating whitespace as word boundaries.
            if ch == '\0' || ch == '\u{0002}' || ch.is_whitespace() || ch.is_control() {
                flush_word(
                    &mut words,
                    &mut current_text,
                    &mut word_bounds,
                    current_line,
                    current_paragraph,
                );
                continue;
            }
            newline_run = 0;

            let (mut l, mut r, mut b, mut t) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
            let has_box =
                unsafe { text_get_char_box(text_page, i, &mut l, &mut r, &mut b, &mut t) };
            let (x0, y0, x1, y1) = if has_box != 0 {
                to_norm_rect(l, r, b, t)
            } else {
                (0.0, 0.0, 0.0, 0.0)
            };
            let char_h = (y1 - y0).max(0.004);

            if current_text.is_empty() {
                if let Some((prev_y, prev_h)) = last_line_y {
                    let ref_h = prev_h.max(char_h).max(0.006);
                    let dy = (y0 - prev_y).abs();
                    if blank_line_break || dy > ref_h * 1.45 {
                        current_line += 1;
                        current_paragraph += 1;
                    } else if saw_newline_since_word || dy > ref_h * 0.55 {
                        current_line += 1;
                    }
                }
                saw_newline_since_word = false;
                blank_line_break = false;
                last_line_y = Some((y0, char_h));
            }

            current_text.push(ch);
            if has_box != 0 {
                word_bounds = Some(match word_bounds {
                    Some((bx0, by0, bx1, by1)) => {
                        (bx0.min(x0), by0.min(y0), bx1.max(x1), by1.max(y1))
                    }
                    None => (x0, y0, x1, y1),
                });
            }
        }
        flush_word(
            &mut words,
            &mut current_text,
            &mut word_bounds,
            current_line,
            current_paragraph,
        );

        unsafe {
            text_close_page(text_page);
            (api.close_page)(page);
        }
        Ok(words)
    }

    /// Extracts clickable link annotations for one page via `FPDFLink_*`.
    pub fn page_links(&self, page_index: usize) -> Result<Vec<PageLink>, String> {
        if page_index >= self.page_count {
            return Ok(Vec::new());
        }
        let api = load_api()?;
        let (Some(link_enumerate), Some(link_get_annot_rect), Some(link_get_action)) = (
            api.link_enumerate,
            api.link_get_annot_rect,
            api.link_get_action,
        ) else {
            return Ok(Vec::new());
        };
        let inner = self
            .inner
            .lock()
            .map_err(|_| "PDF session lock poisoned".to_string())?;
        let _guard = PDFIUM_LOCK
            .lock()
            .map_err(|_| "PDFium lock poisoned".to_string())?;
        let page = unsafe { (api.load_page)(inner.doc, page_index as c_int) };
        if page.is_null() {
            return Err(format!(
                "Не удалось загрузить страницу PDF {}",
                page_index + 1
            ));
        }
        let page_w = unsafe { (api.get_page_width_f)(page) }.max(1.0);
        let page_h = unsafe { (api.get_page_height_f)(page) }.max(1.0);
        const DEV_SCALE: i32 = 10_000;
        let page_to_device = api.page_to_device;
        let normalize = |left: f32, top: f32, right: f32, bottom: f32| -> Option<PageRect> {
            let (x0, y0, x1, y1) = if let Some(page_to_device) = page_to_device {
                let (mut dx0, mut dy0, mut dx1, mut dy1) = (0, 0, 0, 0);
                let ok0 = unsafe {
                    page_to_device(
                        page,
                        0,
                        0,
                        DEV_SCALE,
                        DEV_SCALE,
                        0,
                        left as f64,
                        top as f64,
                        &mut dx0,
                        &mut dy0,
                    )
                };
                let ok1 = unsafe {
                    page_to_device(
                        page,
                        0,
                        0,
                        DEV_SCALE,
                        DEV_SCALE,
                        0,
                        right as f64,
                        bottom as f64,
                        &mut dx1,
                        &mut dy1,
                    )
                };
                if ok0 != 0 && ok1 != 0 {
                    (
                        (dx0.min(dx1) as f32 / DEV_SCALE as f32).clamp(0.0, 1.0),
                        (dy0.min(dy1) as f32 / DEV_SCALE as f32).clamp(0.0, 1.0),
                        (dx0.max(dx1) as f32 / DEV_SCALE as f32).clamp(0.0, 1.0),
                        (dy0.max(dy1) as f32 / DEV_SCALE as f32).clamp(0.0, 1.0),
                    )
                } else {
                    (
                        (left.min(right) / page_w).clamp(0.0, 1.0),
                        ((page_h - top.max(bottom)) / page_h).clamp(0.0, 1.0),
                        (left.max(right) / page_w).clamp(0.0, 1.0),
                        ((page_h - top.min(bottom)) / page_h).clamp(0.0, 1.0),
                    )
                }
            } else {
                (
                    (left.min(right) / page_w).clamp(0.0, 1.0),
                    ((page_h - top.max(bottom)) / page_h).clamp(0.0, 1.0),
                    (left.max(right) / page_w).clamp(0.0, 1.0),
                    ((page_h - top.min(bottom)) / page_h).clamp(0.0, 1.0),
                )
            };
            let w = x1 - x0;
            let h = y1 - y0;
            if w <= 0.001 || h <= 0.001 {
                return None;
            }
            Some(PageRect { x: x0, y: y0, w, h })
        };

        let mut links = Vec::new();
        let mut start_pos: c_int = 0;
        let mut link: FpdfLink = std::ptr::null_mut();
        while unsafe { link_enumerate(page, &mut start_pos, &mut link) } != 0 {
            if links.len() >= 4096 {
                break;
            }
            let mut raw_rect = FsRectF::default();
            if unsafe { link_get_annot_rect(link, &mut raw_rect) } == 0 {
                continue;
            }
            let Some(rect) =
                normalize(raw_rect.left, raw_rect.top, raw_rect.right, raw_rect.bottom)
            else {
                continue;
            };
            let mut target = None;
            let action = unsafe { link_get_action(link) };
            if !action.is_null()
                && api.action_get_type.map(|f| unsafe { f(action) }) == Some(PDFACTION_URI)
                && let Some(get_uri) = api.action_get_uri_path
            {
                let needed = unsafe { get_uri(inner.doc, action, std::ptr::null_mut(), 0) };
                if needed > 0 && needed <= MAX_URI_LEN {
                    let mut buf = vec![0u8; needed as usize];
                    let written =
                        unsafe { get_uri(inner.doc, action, buf.as_mut_ptr().cast(), needed) };
                    let len = (written as usize).min(buf.len());
                    let uri = decode_pdf_uri(&buf[..len]);
                    if !uri.is_empty() {
                        target = Some(LinkTarget::Url(uri));
                    }
                }
            }
            if target.is_none() {
                let action_dest = if !action.is_null() {
                    api.action_get_dest
                        .map(|f| unsafe { f(inner.doc, action) })
                        .unwrap_or(std::ptr::null_mut())
                } else {
                    std::ptr::null_mut()
                };
                let dest = if !action_dest.is_null() {
                    action_dest
                } else {
                    api.link_get_dest
                        .map(|f| unsafe { f(inner.doc, link) })
                        .unwrap_or(std::ptr::null_mut())
                };
                if !dest.is_null()
                    && let Some(dest_page_index) = api.dest_get_dest_page_index
                {
                    let idx = unsafe { dest_page_index(inner.doc, dest) };
                    if idx >= 0 && (idx as usize) < self.page_count {
                        target = Some(LinkTarget::Page(idx as usize));
                    }
                }
            }
            if let Some(target) = target {
                links.push(PageLink { rect, target });
            }
        }
        unsafe { (api.close_page)(page) };
        Ok(links)
    }
}

fn decode_pdf_uri(raw: &[u8]) -> String {
    let raw = if raw.last() == Some(&0) {
        &raw[..raw.len() - 1]
    } else {
        raw
    };
    let utf16 = raw.len() >= 2 && raw.len() % 2 == 0 && raw.contains(&0);
    if utf16 {
        let units: Vec<u16> = raw
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_le_bytes(*pair))
            .take_while(|&unit| unit != 0)
            .collect();
        String::from_utf16_lossy(&units)
    } else {
        String::from_utf8_lossy(raw).into_owned()
    }
}

/// Wraps an already-BGRA buffer directly into `gpui::RenderImage` with zero copy or swizzle.
pub fn bgra_bytes_to_render_image(
    width: u32,
    height: u32,
    bgra: Vec<u8>,
) -> Result<Arc<RenderImage>, String> {
    let buffer = ImageBuffer::<Rgba<u8>, Vec<u8>>::from_raw(width, height, bgra)
        .ok_or_else(|| "Некорректный размер BGRA-буфера".to_string())?;
    Ok(Arc::new(RenderImage::new(smallvec![Frame::new(buffer)])))
}

/// Converts an in-place RGBA buffer into BGRA and wraps it in `gpui::RenderImage` without reallocating.
pub fn rgba_in_place_to_render_image(
    width: u32,
    height: u32,
    mut rgba: Vec<u8>,
) -> Result<Arc<RenderImage>, String> {
    for px in rgba.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }
    bgra_bytes_to_render_image(width, height, rgba)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn minimal_pdf_with_link() -> Vec<u8> {
        let objects = [
            b"<< /Type /Catalog /Pages 2 0 R >>".as_slice(),
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".as_slice(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Annots [4 0 R] >>".as_slice(),
            b"<< /Type /Annot /Subtype /Link /Rect [50 50 150 100] /Border [0 0 0] /A << /S /URI /URI (https://example.com) >> >>".as_slice(),
        ];
        let mut pdf = b"%PDF-1.4\n".to_vec();
        let mut offsets = Vec::with_capacity(objects.len());
        for (index, body) in objects.iter().enumerate() {
            offsets.push(pdf.len());
            pdf.extend_from_slice(format!("{} 0 obj\n", index + 1).as_bytes());
            pdf.extend_from_slice(body);
            pdf.extend_from_slice(b"\nendobj\n");
        }
        let xref_offset = pdf.len();
        pdf.extend_from_slice(format!("xref\n0 {}\n", objects.len() + 1).as_bytes());
        pdf.extend_from_slice(b"0000000000 65535 f \n");
        for offset in offsets {
            pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
        }
        pdf.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n",
                objects.len() + 1
            )
            .as_bytes(),
        );
        pdf
    }

    #[test]
    fn pdfium_reads_page_metrics_and_supports_cancel() {
        let bytes = minimal_pdf_with_link();
        let dir = std::env::temp_dir().join(format!(
            "iris-pdfium-metrics-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("metrics.pdf");
        std::fs::write(&path, bytes).unwrap();
        let session = match PdfSession::open(&path) {
            Ok(session) => session,
            Err(_) => {
                let _ = std::fs::remove_dir_all(&dir);
                return;
            }
        };
        assert_eq!(session.page_count(), 1);
        assert_eq!(session.page_metrics().len(), 1);
        assert!((session.page_metrics()[0].width_pt - 200.0).abs() < 0.5);
        assert!((session.page_metrics()[0].height_pt - 200.0).abs() < 0.5);
        let cancel = AtomicBool::new(true);
        let res = session.render_region_cancellable(0, 256, 256, None, false, Some(&cancel)).unwrap();
        assert!(res.is_none());
        assert_eq!(PdfSession::active_pages(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pdfium_page_links_extracts_uri_annotation() {
        let path = std::env::temp_dir().join(format!(
            "iris-pdf-link-test-{}-{}.pdf",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::write(&path, minimal_pdf_with_link()).unwrap();
        let session = match PdfSession::open(&path) {
            Ok(session) => session,
            Err(err) => {
                let _ = std::fs::remove_file(&path);
                eprintln!("skipping pdfium link check: {err}");
                return;
            }
        };
        let links = session.page_links(0).expect("page links should load");
        let _ = std::fs::remove_file(&path);
        assert_eq!(links.len(), 1);
        assert_eq!(
            links[0].target,
            LinkTarget::Url("https://example.com".to_string())
        );
        let rect = links[0].rect;
        assert!(
            rect.x >= 0.0
                && rect.y >= 0.0
                && rect.x + rect.w <= 1.0
                && rect.y + rect.h <= 1.0
                && rect.w > 0.0
                && rect.h > 0.0
        );
    }
}
