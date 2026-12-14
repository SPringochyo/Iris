//! Zero-copy PDFium rendering over memory-mapped PDF files (`memmap2`).
//!
//! Dynamically loads `libpdfium.so` or LibreOffice's `libpdfiumlo.so`, opens
//! documents through `FPDF_LoadMemDocument64` without copying the file into a
//! heap `Vec<u8>`, and rasterizes directly into caller-owned BGRA buffers that
//! move straight into `gpui::RenderImage` with zero channel conversion or PNG
//! round-trips.

use std::ffi::{c_char, c_int, c_void};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use gpui::RenderImage;
use image::{Frame, ImageBuffer, Rgba};
use libloading::Library;
use memmap2::Mmap;
use smallvec::smallvec;

type FpdfDocument = *mut c_void;
type FpdfPage = *mut c_void;
type FpdfBitmap = *mut c_void;
type FpdfDword = u32;

const FPDF_BITMAP_BGRA: c_int = 4;
const FPDF_ANNOT: c_int = 0x01;
const FPDF_LCD_TEXT: c_int = 0x02;
#[cfg(unix)]
const MMAP_TRIM_MIN_BYTES: usize = 4 * 1024 * 1024;
const RENDERS_PER_MMAP_TRIM: u32 = 8;
const RENDERS_PER_SESSION_REOPEN: u32 = 24;
const SESSION_REOPEN_MIN_PAGES: usize = 40;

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
    renders_since_trim: u32,
    renders_since_reopen: u32,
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
        let page0 = unsafe { (api.load_page)(doc, 0) };
        let aspect = if !page0.is_null() {
            let w = unsafe { (api.get_page_width_f)(page0) };
            let h = unsafe { (api.get_page_height_f)(page0) };
            unsafe { (api.close_page)(page0) };
            if w > 0.0 && h > 0.0 {
                h / w
            } else {
                842.0 / 595.0
            }
        } else {
            842.0 / 595.0
        };

        Ok(Arc::new(Self {
            inner: Mutex::new(PdfSessionInner {
                doc,
                _mmap: mmap,
                _file: file,
                renders_since_trim: 0,
                renders_since_reopen: 0,
            }),
            page_count: page_count as usize,
            aspect,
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
        let mut bgra = vec![0u8; byte_len];

        {
            let mut inner = self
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
                return Err("Не удалось выделить PDFium-битмап".to_string());
            }
            unsafe {
                (api.bitmap_fill_rect)(bitmap, 0, 0, tile_w, tile_h, 0xFFFF_FFFF);
                (api.render_page_bitmap)(
                    bitmap,
                    page,
                    -left,
                    -top,
                    full_w,
                    full_h,
                    0,
                    if lcd_text {
                        FPDF_ANNOT | FPDF_LCD_TEXT
                    } else {
                        FPDF_ANNOT
                    },
                );
                (api.bitmap_destroy)(bitmap);
                (api.close_page)(page);
            }

            inner.renders_since_trim = inner.renders_since_trim.saturating_add(1);
            inner.renders_since_reopen = inner.renders_since_reopen.saturating_add(1);
            if inner.renders_since_reopen >= RENDERS_PER_SESSION_REOPEN
                && self.page_count >= SESSION_REOPEN_MIN_PAGES
            {
                inner.renders_since_reopen = 0;
                inner.renders_since_trim = 0;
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
                }
            } else if inner.renders_since_trim >= RENDERS_PER_MMAP_TRIM {
                inner.renders_since_trim = 0;
                inner.trim_mmap_rss();
            }
        }

        bgra_bytes_to_render_image(tile_w as u32, tile_h as u32, bgra)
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
        for px in rgba.chunks_exact_mut(4) {
            px.swap(0, 2);
        }
        let tmp = out.with_extension("png.tmp");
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
    for px in rgba.chunks_exact_mut(4) {
        px.swap(0, 2);
    }
    bgra_bytes_to_render_image(width, height, rgba)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pdfium_session_renders_full_and_clipped_bgra_zero_copy() {
        let sample = Path::new("samples/iris-demo.pdf");
        if !sample.exists() {
            return;
        }
        let session = match PdfSession::open(sample) {
            Ok(session) => session,
            Err(err) => {
                eprintln!("skipping pdfium zero-copy check: {err}");
                return;
            }
        };
        assert!(session.page_count() >= 1);

        let full = session
            .render_region(0, 600, 800, None)
            .expect("full render should succeed");
        let full_bytes = full.as_bytes(0).expect("frame 0 present");
        assert_eq!(full_bytes.len(), 600 * 800 * 4);
        assert!(full_bytes.as_chunks::<4>().0.iter().any(|px| px[0] < 240));

        let clip = session
            .render_region(0, 2400, 3200, Some((128, 128, 768, 896)))
            .expect("clipped render should succeed");
        let clip_bytes = clip.as_bytes(0).expect("clip frame 0 present");
        assert_eq!(clip_bytes.len(), (768 - 128) * (896 - 128) * 4);
    }
}
