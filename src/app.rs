//! Application state, screens, reader lifecycle, navigation, import flows,
//! selection state, document zoom, wheel routing and background page prefetch.
//!
//! `IrisApp` owns the library and the optional open `ReaderState`. View modules
//! render from this state and report user actions through `cx.listener`.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use lru::LruCache;

use gpui::prelude::*;
use gpui::{
    Context, Entity, FocusHandle, KeystrokeEvent, Point, Render, ScrollHandle, SpringConfig,
    SpringState, Subscription, Window, div, point,
};

use crate::ui::metrics::px;

use crate::doc::Document;
use crate::i18n::{self, Language, tr};
use crate::model::{
    Book, Format, Library, SpreadMode, ensure_dirs, import_paths, load_library, looks_like_text,
    now_ts, save_library, scan_folder,
};
use crate::text_field::{FieldColors, TextField};
use crate::theme::{AccentColor, Palette, ThemeKind, ui_font};
use crate::ui::{ButtonKind, action_button, icons, style};

pub(crate) const MIN_READER_ZOOM: f32 = 0.5;
pub(crate) const MAX_READER_ZOOM: f32 = 5.0;
pub(crate) const SPREAD_GAP: f32 = 16.0;

pub(crate) fn spread_count(page_count: usize, mode: SpreadMode) -> usize {
    match mode {
        SpreadMode::Single => page_count,
        SpreadMode::OddEven => page_count.div_ceil(2),
        SpreadMode::EvenOdd => {
            if page_count == 0 {
                0
            } else {
                page_count / 2 + 1
            }
        }
    }
}

pub(crate) fn spread_of_page(page: usize, mode: SpreadMode) -> usize {
    match mode {
        SpreadMode::Single => page,
        SpreadMode::OddEven => page / 2,
        SpreadMode::EvenOdd => page.div_ceil(2),
    }
}

pub(crate) fn spread_pages(
    spread: usize,
    page_count: usize,
    mode: SpreadMode,
) -> (Option<usize>, Option<usize>) {
    if spread >= spread_count(page_count, mode) {
        return (None, None);
    }
    match mode {
        SpreadMode::Single => (Some(spread), None),
        SpreadMode::OddEven => {
            let left = spread * 2;
            let right = left + 1;
            (
                (left < page_count).then_some(left),
                (right < page_count).then_some(right),
            )
        }
        SpreadMode::EvenOdd => {
            let right = spread * 2;
            let left = spread.checked_sub(1).map(|index| index * 2 + 1);
            (
                left.filter(|page| *page < page_count),
                (right < page_count).then_some(right),
            )
        }
    }
}

pub(crate) fn spread_first_page(
    spread: usize,
    page_count: usize,
    mode: SpreadMode,
) -> Option<usize> {
    let (left, right) = spread_pages(spread, page_count, mode);
    left.or(right)
}

pub(crate) fn spread_last_page(
    spread: usize,
    page_count: usize,
    mode: SpreadMode,
) -> Option<usize> {
    let (left, right) = spread_pages(spread, page_count, mode);
    right.or(left)
}

pub(crate) fn spread_step_page(
    page: usize,
    page_count: usize,
    mode: SpreadMode,
    forward: bool,
) -> usize {
    if page_count == 0 {
        return 0;
    }
    let page = page.min(page_count - 1);
    if !mode.two_page() {
        return if forward {
            (page + 1).min(page_count - 1)
        } else {
            page.saturating_sub(1)
        };
    }
    let spread = spread_of_page(page, mode);
    let count = spread_count(page_count, mode);
    let target = if forward {
        if spread + 1 >= count {
            return page;
        }
        spread + 1
    } else {
        if spread == 0 {
            return page;
        }
        spread - 1
    };
    spread_first_page(target, page_count, mode).unwrap_or(page)
}

pub(crate) fn spread_width(page_width: f32, mode: SpreadMode) -> f32 {
    if mode.two_page() {
        page_width * 2.0 + SPREAD_GAP
    } else {
        page_width
    }
}

fn page_within_prefetch_window(page: usize, current: usize, mode: SpreadMode) -> bool {
    if mode.two_page() {
        spread_of_page(page, mode).abs_diff(spread_of_page(current, mode)) <= 2
    } else {
        page.abs_diff(current) <= 3
    }
}

fn fixed_target_pages(
    current: usize,
    page_count: usize,
    mode: SpreadMode,
    continuous: bool,
    extra: Option<usize>,
) -> Vec<usize> {
    let mut targets = Vec::new();
    if page_count == 0 {
        return targets;
    }
    let current = current.min(page_count - 1);
    let spread = spread_of_page(current, mode);
    let rows = spread_count(page_count, mode);
    let first_spread = if continuous {
        spread.saturating_sub(1)
    } else {
        spread
    };
    let last_spread = if continuous {
        (spread + 1).min(rows.saturating_sub(1))
    } else {
        spread
    };
    for row in first_spread..=last_spread {
        let (left, right) = spread_pages(row, page_count, mode);
        for page in left.into_iter().chain(right) {
            if !targets.contains(&page) {
                targets.push(page);
            }
        }
    }
    if let Some(extra) = extra
        && extra < page_count
        && !targets.contains(&extra)
    {
        targets.push(extra);
    }
    targets
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Screen {
    Library,
    Reader,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NavSection {
    All,
    Reading,
    Favorites,
    Authors,
    Formats,
    Folder,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReaderPanel {
    None,
    Contents,
    Search,
    Bookmarks,
    Settings,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SearchLocation {
    Section(usize),
    Page(usize),
    Sheet(usize),
}

#[derive(Clone, Debug)]
pub(crate) struct SearchHit {
    pub title: String,
    pub snippet: String,
    pub location: SearchLocation,
}

pub(crate) const L1_PAGE_CACHE_CAPACITY: usize = 8;
pub(crate) const L1_PAGE_CACHE_MAX_BYTES: usize = 48 * 1024 * 1024;
pub(crate) const TWO_PAGE_L1_PAGE_CACHE_CAPACITY: usize = 10;
pub(crate) const TWO_PAGE_L1_PAGE_CACHE_MAX_BYTES: usize = 64 * 1024 * 1024;
pub(crate) const L1_PAGE_CACHE_MIN_ENTRIES: usize = 2;
pub(crate) const L2_THUMB_CACHE_CAPACITY: usize = 32;
pub(crate) const L2_THUMB_CACHE_MAX_BYTES: usize = 8 * 1024 * 1024;
pub(crate) const L2_THUMB_WIDTH_PX: u32 = crate::pdf_scheduler::PREVIEW_WIDTH_PX;
pub(crate) const FLOW_VIRTUALIZE_THRESHOLD: usize = 24;
pub(crate) const CLIP_THRESHOLD_PX: i32 = 4096;
pub(crate) const SUPERSAMPLE_2X_MAX_PHYS_W: u32 = 1350;
pub(crate) const SUPERSAMPLE_2X_MAX_DIM: u32 = 4096;
pub(crate) const MAX_PREFETCH_SHARP_BYTES: u64 = 16 * 1024 * 1024;

/// Returns freed heap pages from glibc arenas back to the OS on Linux.
pub(crate) fn trim_allocator_heap() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    unsafe {
        unsafe extern "C" {
            fn malloc_trim(pad: usize) -> std::ffi::c_int;
        }
        let _ = malloc_trim(0);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct PageClip {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub full_w: i32,
    pub full_h: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct PageKey {
    pub page: usize,
    pub width_px: u32,
    pub height_px: u32,
    pub clip: Option<PageClip>,
}

pub(crate) struct PageCache {
    pub l1: LruCache<PageKey, Arc<gpui::RenderImage>>,
    pub l1_bytes: usize,
    l1_max_bytes: usize,
    pub l2_thumbs: LruCache<usize, Arc<gpui::RenderImage>>,
    pub l2_bytes: usize,
    pub pending_gpu_drops: Vec<Arc<gpui::RenderImage>>,
}

impl PageCache {
    pub fn new() -> Self {
        Self {
            l1: LruCache::new(NonZeroUsize::new(L1_PAGE_CACHE_CAPACITY).unwrap()),
            l1_bytes: 0,
            l1_max_bytes: L1_PAGE_CACHE_MAX_BYTES,
            l2_thumbs: LruCache::new(NonZeroUsize::new(L2_THUMB_CACHE_CAPACITY).unwrap()),
            l2_bytes: 0,
            pending_gpu_drops: Vec::new(),
        }
    }

    pub fn insert_l1_protected(
        &mut self,
        key: PageKey,
        image: Arc<gpui::RenderImage>,
        protected_pages: &HashSet<usize>,
    ) -> Vec<PageKey> {
        let mut evicted_keys = Vec::new();
        let same_ptr = self
            .l1
            .peek(&key)
            .is_some_and(|existing| Arc::ptr_eq(existing, &image));
        if same_ptr {
            self.l1.promote(&key);
            return evicted_keys;
        }
        // Reclaim obsolete zoom widths for this same page before pushing so neighbors are not evicted.
        let obsolete: Vec<PageKey> = self
            .l1
            .iter()
            .filter(|(k, _)| {
                k.page == key.page
                    && (k.width_px != key.width_px || k.height_px != key.height_px)
                    && (key.clip.is_none() || k.clip.is_some())
            })
            .map(|(k, _)| *k)
            .collect();
        for old_key in obsolete {
            if let Some(evicted) = self.l1.pop(&old_key) {
                self.l1_bytes = self
                    .l1_bytes
                    .saturating_sub(crate::ui::render_image_bytes(&evicted));
                self.pending_gpu_drops.push(evicted);
                evicted_keys.push(old_key);
            }
        }
        let new_bytes = crate::ui::render_image_bytes(&image);
        if let Some(replaced) = self.l1.pop(&key) {
            self.l1_bytes = self
                .l1_bytes
                .saturating_sub(crate::ui::render_image_bytes(&replaced));
            self.pending_gpu_drops.push(replaced);
        }
        while self.l1.len() >= L1_PAGE_CACHE_MIN_ENTRIES
            && self.l1_bytes + new_bytes > self.l1_max_bytes
        {
            let candidate = self
                .l1
                .iter()
                .rev()
                .find(|(k, _)| !protected_pages.contains(&k.page))
                .map(|(k, _)| *k);
            let Some(evict_key) = candidate else {
                break;
            };
            if let Some(evicted) = self.l1.pop(&evict_key) {
                self.l1_bytes = self
                    .l1_bytes
                    .saturating_sub(crate::ui::render_image_bytes(&evicted));
                self.pending_gpu_drops.push(evicted);
                evicted_keys.push(evict_key);
            }
        }
        if let Some((old_key, evicted)) = self.l1.push(key, image) {
            self.l1_bytes = self
                .l1_bytes
                .saturating_sub(crate::ui::render_image_bytes(&evicted));
            self.pending_gpu_drops.push(evicted);
            evicted_keys.push(old_key);
        }
        self.l1_bytes += new_bytes;
        self.sync_telemetry();
        evicted_keys
    }

    pub fn insert_l2_protected(
        &mut self,
        page: usize,
        thumb: Arc<gpui::RenderImage>,
        protected_pages: &HashSet<usize>,
    ) -> Vec<usize> {
        let mut evicted_pages = Vec::new();
        let same_ptr = self
            .l2_thumbs
            .peek(&page)
            .is_some_and(|existing| Arc::ptr_eq(existing, &thumb));
        if same_ptr {
            self.l2_thumbs.promote(&page);
            return evicted_pages;
        }
        let new_bytes = crate::ui::render_image_bytes(&thumb);
        if let Some(replaced) = self.l2_thumbs.pop(&page) {
            self.l2_bytes = self
                .l2_bytes
                .saturating_sub(crate::ui::render_image_bytes(&replaced));
            self.pending_gpu_drops.push(replaced);
        }
        while !self.l2_thumbs.is_empty() && self.l2_bytes + new_bytes > L2_THUMB_CACHE_MAX_BYTES {
            let candidate = self
                .l2_thumbs
                .iter()
                .rev()
                .find(|(p, _)| !protected_pages.contains(p))
                .map(|(p, _)| *p);
            let Some(evict_page) = candidate else {
                break;
            };
            if let Some(evicted) = self.l2_thumbs.pop(&evict_page) {
                self.l2_bytes = self
                    .l2_bytes
                    .saturating_sub(crate::ui::render_image_bytes(&evicted));
                self.pending_gpu_drops.push(evicted);
                evicted_pages.push(evict_page);
            }
        }
        if let Some((old_page, evicted)) = self.l2_thumbs.push(page, thumb) {
            self.l2_bytes = self
                .l2_bytes
                .saturating_sub(crate::ui::render_image_bytes(&evicted));
            self.pending_gpu_drops.push(evicted);
            evicted_pages.push(old_page);
        }
        self.l2_bytes += new_bytes;
        self.sync_telemetry();
        evicted_pages
    }

    pub fn insert_l1(&mut self, key: PageKey, image: Arc<gpui::RenderImage>) {
        let _ = self.insert_l1_protected(key, image, &HashSet::new());
    }

    /// Two-page spreads cache visible rows (two pages per row) within a larger
    /// budget; single-page mode keeps the original limits.
    pub fn set_two_page(&mut self, enabled: bool) {
        let (capacity, max_bytes) = if enabled {
            (
                TWO_PAGE_L1_PAGE_CACHE_CAPACITY,
                TWO_PAGE_L1_PAGE_CACHE_MAX_BYTES,
            )
        } else {
            (L1_PAGE_CACHE_CAPACITY, L1_PAGE_CACHE_MAX_BYTES)
        };
        if self.l1_max_bytes == max_bytes && self.l1.cap().get() == capacity {
            return;
        }
        self.l1_max_bytes = max_bytes;
        while self.l1.len() > capacity {
            let Some((_, evicted)) = self.l1.pop_lru() else {
                break;
            };
            self.l1_bytes = self
                .l1_bytes
                .saturating_sub(crate::ui::render_image_bytes(&evicted));
            self.pending_gpu_drops.push(evicted);
        }
        self.l1.resize(NonZeroUsize::new(capacity).unwrap());
        while self.l1.len() > L1_PAGE_CACHE_MIN_ENTRIES && self.l1_bytes > max_bytes {
            let Some((_, evicted)) = self.l1.pop_lru() else {
                break;
            };
            self.l1_bytes = self
                .l1_bytes
                .saturating_sub(crate::ui::render_image_bytes(&evicted));
            self.pending_gpu_drops.push(evicted);
        }
    }

    pub fn l1_max_bytes(&self) -> usize {
        self.l1_max_bytes
    }

    pub fn insert_l2(&mut self, page: usize, thumb: Arc<gpui::RenderImage>) {
        let _ = self.insert_l2_protected(page, thumb, &HashSet::new());
    }

    /// Resolves the sharpest available image for painting without disk syscalls.
    pub fn resolve_for_paint(
        &self,
        key: PageKey,
    ) -> Option<(Arc<gpui::RenderImage>, Option<PageClip>)> {
        if let Some(exact) = self.l1.peek(&key) {
            return Some((exact.clone(), key.clip));
        }
        // Prefer the sharpest unclipped L1 image for this page (>= target first, else max width).
        let best_unclipped = self
            .l1
            .iter()
            .filter(|(k, _)| k.page == key.page && k.clip.is_none())
            .max_by_key(|(k, _)| {
                let covers = u8::from(k.width_px >= key.width_px);
                (
                    covers,
                    if covers == 1 {
                        u32::MAX - k.width_px
                    } else {
                        k.width_px
                    },
                )
            });
        if let Some((k, img)) = best_unclipped {
            return Some((img.clone(), k.clip));
        }
        if let Some((k, img)) = self
            .l1
            .iter()
            .filter(|(k, _)| k.page == key.page)
            .max_by_key(|(k, _)| k.width_px)
        {
            return Some((img.clone(), k.clip));
        }
        self.l2_thumbs
            .peek(&key.page)
            .map(|thumb| (thumb.clone(), None))
    }

    /// Returns a full-page background image (unclipped L1 or L2 thumbnail) for clipped zoom tiles.
    pub fn resolve_full_background(&self, page: usize) -> Option<Arc<gpui::RenderImage>> {
        if let Some((_, img)) = self
            .l1
            .iter()
            .filter(|(k, _)| k.page == page && k.clip.is_none())
            .max_by_key(|(k, _)| k.width_px)
        {
            return Some(img.clone());
        }
        self.l2_thumbs.peek(&page).cloned()
    }

    pub fn sync_telemetry(&self) {
        #[cfg(any(debug_assertions, feature = "mem-telemetry"))]
        {
            let drop_bytes: usize = self
                .pending_gpu_drops
                .iter()
                .map(|img| crate::ui::render_image_bytes(img))
                .sum();
            crate::telemetry::set_cache_state(
                self.l1_bytes,
                self.l1.len(),
                self.l2_bytes,
                drop_bytes,
                self.pending_gpu_drops.len(),
            );
        }
    }

    pub fn clear_all(&mut self) {
        for (_, img) in self.l1.iter() {
            self.pending_gpu_drops.push(img.clone());
        }
        for (_, img) in self.l2_thumbs.iter() {
            self.pending_gpu_drops.push(img.clone());
        }
        self.l1.clear();
        self.l2_thumbs.clear();
        self.l1_bytes = 0;
        self.l2_bytes = 0;
        self.sync_telemetry();
    }
}

#[derive(Clone, Debug)]
pub(crate) struct PageJob {
    pub book_id: u64,
    pub generation: u64,
    pub key: PageKey,
    pub is_thumb: bool,
    pub lcd_text: bool,
    pub kind: crate::doc::FixedKind,
    pub path: PathBuf,
    pub session: Option<Arc<crate::doc::pdfium::PdfSession>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct FlowKey {
    pub section: usize,
    pub block: usize,
    pub sub: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FlowPoint {
    pub key: FlowKey,
    pub offset: usize,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct FlowSelection {
    pub anchor: Option<FlowPoint>,
    pub focus: Option<FlowPoint>,
    pub dragging: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SheetCellPos {
    pub row: usize,
    pub col: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SheetSelection {
    pub anchor: SheetCellPos,
    pub focus: SheetCellPos,
    pub dragging: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct PagePoint {
    pub page: usize,
    pub word: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PageSelection {
    pub anchor: PagePoint,
    pub focus: PagePoint,
}

pub(crate) struct ReaderState {
    pub book_id: u64,
    pub doc: Document,
    pub page: usize,
    pub zoom: f32,
    pub spread: SpreadMode,
    pub panel: ReaderPanel,
    pub scroll: ScrollHandle,
    pub page_scroll: ScrollHandle,
    pub page_words_cache: BTreeMap<usize, Vec<crate::doc::PageWord>>,
    pub page_words_loading: HashSet<usize>,
    pub page_links_cache: BTreeMap<usize, Vec<crate::doc::PageLink>>,
    pub page_links_loading: HashSet<usize>,
    pub page_selection: Option<PageSelection>,
    pub page_selecting: bool,
    pub page_drag_start: Option<Point<gpui::Pixels>>,
    pub page_dragged: bool,
    pub flow_selection: FlowSelection,
    pub flow_layout_key: Option<FlowLayoutKey>,
    pub flow_section_heights: Vec<f32>,
    pub flow_heights_measured: bool,
    pub code_scrolls: BTreeMap<(usize, usize), ScrollHandle>,
    pub source_scroll_x: f32,
    pub hscroll_drag: Rc<RefCell<Option<f32>>>,
    pub sheet_selection: Option<SheetSelection>,
    pub wheel_accum: f32,
    pub pending_scroll: Option<f32>,
    pub restored: bool,
    pub current_section: usize,
    pub hits: Vec<SearchHit>,
    pub query: String,
    pub search_regex: bool,
    pub search_case_sensitive: bool,
    pub search_matcher: Option<crate::search::SearchMatcher>,
    pub search_error: Option<String>,
    pub search_text_loading: bool,
    pub sheet_index: usize,
    pub sheet_scroll: ScrollHandle,
    pub page_cache: PageCache,
    pub scale_factor: f32,
    pub viewport_size: gpui::Size<gpui::Pixels>,
    pub nav_generation: Arc<AtomicU64>,
    pub active_page: Arc<AtomicUsize>,
    pub last_page_key: Option<PageKey>,
    pub last_secondary_page_key: Option<PageKey>,
    pub failed_page_keys: HashSet<PageKey>,
    pub scroll_velocity: f32,
    pub scroll_direction: i8,
    pub last_scroll_sample: Option<(std::time::Instant, f32)>,
    pub active_pdf_pages: HashSet<usize>,
    pub image_error: Option<String>,
    pub footer_scrollbar_drag: Rc<RefCell<Option<f32>>>,
    pub toc_collapsed: HashSet<usize>,
    pub toc_hint: Option<usize>,
    pub toc_scroll: ScrollHandle,
    pub toc_scrollbar_drag: Rc<RefCell<Option<f32>>>,
    pub presentation: bool,
    pub presentation_entered_fullscreen: bool,
    pub presentation_exiting_fullscreen: bool,
    pub presentation_restore_zoom: Option<f32>,
    pub pending_continuous_page: Option<usize>,
    pub continuous_layout: Option<(u32, u32, u32, u32, u32)>,
    pub pending_flow_link: Option<String>,
    pub pan: Option<ReaderPan>,
}

#[derive(Clone, Copy)]
pub(crate) struct ReaderPan {
    pub start: Point<gpui::Pixels>,
    pub origin: Point<gpui::Pixels>,
    pub source_x: f32,
}

impl ReaderState {
    pub fn new(book: &Book, doc: Document) -> Self {
        // Finished books reopen at the beginning; unfinished books resume.
        let resume = !book.finished;
        let sheet_index = match &doc.content {
            crate::doc::Content::Sheets(sheets) if resume => {
                book.page.min(sheets.sheets.len().saturating_sub(1))
            }
            _ => 0,
        };
        let page = match &doc.content {
            crate::doc::Content::Fixed(fixed) if resume => {
                book.page.min(fixed.page_count.saturating_sub(1))
            }
            crate::doc::Content::Sheets(_) => sheet_index,
            _ => 0,
        };
        let pending_scroll = if resume && doc.format.is_flow() && book.progress > 0.0 {
            Some(book.progress.clamp(0.0, 1.0))
        } else {
            None
        };

        let initial_toc_pos = match &doc.content {
            crate::doc::Content::Fixed(_) => page,
            crate::doc::Content::Sheets(_) => sheet_index,
            crate::doc::Content::Flow(_) => 0,
        };
        let toc_collapsed = default_collapsed_toc(&doc.toc, initial_toc_pos);
        let mut code_scrolls = BTreeMap::new();
        if doc.format == Format::Source
            && let crate::doc::Content::Flow(flow) = &doc.content
        {
            for (si, section) in flow.sections.iter().enumerate() {
                for (bi, block) in section.blocks.iter().enumerate() {
                    if matches!(block, crate::doc::Block::Code { .. }) {
                        code_scrolls.insert((si, bi), ScrollHandle::new());
                    }
                }
            }
        }
        Self {
            book_id: book.id,
            doc,
            page,
            zoom: 1.0,
            spread: book.spread,
            panel: ReaderPanel::None,
            scroll: ScrollHandle::new(),
            page_scroll: ScrollHandle::new(),
            page_words_cache: BTreeMap::new(),
            page_words_loading: HashSet::new(),
            page_links_cache: BTreeMap::new(),
            page_links_loading: HashSet::new(),
            page_selection: None,
            page_selecting: false,
            page_drag_start: None,
            page_dragged: false,
            flow_selection: FlowSelection::default(),
            flow_layout_key: None,
            flow_section_heights: Vec::new(),
            flow_heights_measured: false,
            code_scrolls,
            source_scroll_x: 0.0,
            hscroll_drag: Rc::new(RefCell::new(None)),
            sheet_selection: None,
            wheel_accum: 0.0,
            pending_scroll,
            restored: pending_scroll.is_none(),
            current_section: 0,
            hits: Vec::new(),
            query: String::new(),
            search_regex: false,
            search_case_sensitive: false,
            search_matcher: None,
            search_error: None,
            search_text_loading: false,
            sheet_index,
            sheet_scroll: ScrollHandle::new(),
            page_cache: PageCache::new(),
            scale_factor: 1.0,
            viewport_size: gpui::size(gpui::px(1200.0), gpui::px(800.0)),
            nav_generation: Arc::new(AtomicU64::new(0)),
            active_page: Arc::new(AtomicUsize::new(page)),
            last_page_key: None,
            last_secondary_page_key: None,
            failed_page_keys: HashSet::new(),
            scroll_velocity: 0.0,
            scroll_direction: 0,
            last_scroll_sample: None,
            active_pdf_pages: HashSet::new(),
            image_error: None,
            footer_scrollbar_drag: Rc::new(RefCell::new(None)),
            toc_collapsed,
            toc_hint: None,
            toc_scroll: ScrollHandle::new(),
            toc_scrollbar_drag: Rc::new(RefCell::new(None)),
            presentation: false,
            presentation_entered_fullscreen: false,
            presentation_exiting_fullscreen: false,
            presentation_restore_zoom: None,
            pending_continuous_page: None,
            continuous_layout: None,
            pending_flow_link: None,
            pan: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TocEntryMeta {
    pub depth: u8,
    pub parent: Option<usize>,
    pub has_children: bool,
}

pub(crate) fn compute_toc_meta(toc: &[crate::doc::TocItem]) -> Vec<TocEntryMeta> {
    let mut meta = Vec::with_capacity(toc.len());
    let mut stack: Vec<(usize, u8)> = Vec::new();
    for (index, item) in toc.iter().enumerate() {
        let level = item.level.max(1);
        while let Some(&(_, top_level)) = stack.last() {
            if top_level < level {
                break;
            }
            stack.pop();
        }
        let parent = stack.last().map(|&(idx, _)| idx);
        let depth = stack.len().min(u8::MAX as usize) as u8;
        let has_children = toc
            .get(index + 1)
            .is_some_and(|next| next.level.max(1) > level);
        meta.push(TocEntryMeta {
            depth,
            parent,
            has_children,
        });
        stack.push((index, level));
    }
    meta
}

pub(crate) fn active_toc_index(
    toc: &[crate::doc::TocItem],
    current: usize,
    hint: Option<usize>,
) -> Option<usize> {
    let last_idx = toc.iter().rposition(|item| item.section <= current)?;
    let last_sec = toc[last_idx].section;
    if last_sec == current {
        if let Some(hint_idx) = hint
            && toc
                .get(hint_idx)
                .is_some_and(|item| item.section == current)
        {
            return Some(hint_idx);
        }
        return toc.iter().position(|item| item.section == last_sec);
    }
    Some(last_idx)
}

pub(crate) fn toc_ancestors(meta: &[TocEntryMeta], index: Option<usize>) -> HashSet<usize> {
    let mut ancestors = HashSet::new();
    let mut cur = index.and_then(|idx| meta.get(idx).and_then(|entry| entry.parent));
    while let Some(parent) = cur {
        if !ancestors.insert(parent) {
            break;
        }
        cur = meta.get(parent).and_then(|entry| entry.parent);
    }
    ancestors
}

pub(crate) fn visible_toc_indices(meta: &[TocEntryMeta], collapsed: &HashSet<usize>) -> Vec<usize> {
    let mut visible_flags = vec![true; meta.len()];
    let mut out = Vec::with_capacity(meta.len());
    for (index, entry) in meta.iter().enumerate() {
        let vis = match entry.parent {
            Some(parent) => visible_flags[parent] && !collapsed.contains(&parent),
            None => true,
        };
        visible_flags[index] = vis;
        if vis {
            out.push(index);
        }
    }
    out
}

pub(crate) fn default_collapsed_toc(toc: &[crate::doc::TocItem], current: usize) -> HashSet<usize> {
    if toc.len() <= 60 {
        return HashSet::new();
    }
    let meta = compute_toc_meta(toc);
    let active = active_toc_index(toc, current, None);
    let keep_open = toc_ancestors(&meta, active);
    meta.iter()
        .enumerate()
        .filter_map(|(index, entry)| {
            (entry.has_children && !keep_open.contains(&index)).then_some(index)
        })
        .collect()
}

pub(crate) const MAX_SLIDE_LINES: usize = 14;

const MAX_FLOW_TABLE_COLUMNS: usize = 64;

fn flow_block_len(content: &crate::doc::Content, key: FlowKey) -> Option<usize> {
    match content {
        crate::doc::Content::Flow(flow) => {
            let section = flow.sections.get(key.section)?;
            let block = section.blocks.get(key.block)?;
            match block {
                crate::doc::Block::Heading { spans, .. }
                | crate::doc::Block::Paragraph { spans }
                | crate::doc::Block::Quote { spans }
                | crate::doc::Block::ListItem { spans, .. } => {
                    if key.sub != 0 {
                        return None;
                    }
                    let len: usize = spans.iter().map(|s| s.text.len()).sum();
                    (len > 0).then_some(len)
                }
                crate::doc::Block::Code { text, .. } => {
                    (key.sub == 0 && !text.is_empty()).then_some(text.len())
                }
                crate::doc::Block::Image { caption, .. } => (key.sub == 0)
                    .then_some(caption.as_ref().filter(|c| !c.trim().is_empty()))
                    .flatten()
                    .map(String::len),
                crate::doc::Block::Table { header, rows } => {
                    if key.sub == 0 {
                        return None;
                    }
                    let slot = key.sub - 1;
                    let row_idx = slot / MAX_FLOW_TABLE_COLUMNS;
                    let col = slot % MAX_FLOW_TABLE_COLUMNS;
                    let cell = if row_idx == 0 {
                        header.get(col)
                    } else {
                        rows.get(row_idx - 1).and_then(|r| r.get(col))
                    }?;
                    (!cell.is_empty()).then_some(cell.len())
                }
                crate::doc::Block::Rule => None,
            }
        }
        crate::doc::Content::Fixed(fixed) if fixed.kind == crate::doc::FixedKind::Slides => {
            if key.sub != 0 {
                return None;
            }
            let slide = fixed.slides.get(key.section)?;
            let text = match key.block {
                0 => slide.title.as_str(),
                1 => slide.subtitle.as_deref().unwrap_or(""),
                block => {
                    let line_idx = block - 2;
                    if line_idx >= MAX_SLIDE_LINES {
                        return None;
                    }
                    slide.lines.get(line_idx).map(String::as_str).unwrap_or("")
                }
            };
            (!text.is_empty()).then_some(text.len())
        }
        _ => None,
    }
}

fn link_at_spans(spans: &[crate::doc::Span], offset: usize) -> Option<String> {
    let total: usize = spans.iter().map(|span| span.text.len()).sum();
    if total == 0 {
        return None;
    }
    let offset = offset.min(total - 1);
    let mut cursor = 0usize;
    for span in spans {
        let end = cursor + span.text.len();
        if offset >= cursor && offset < end {
            return span.link.clone();
        }
        cursor = end;
    }
    None
}

fn flow_link_at(content: &crate::doc::Content, key: FlowKey, offset: usize) -> Option<String> {
    if key.sub != 0 {
        return None;
    }
    let crate::doc::Content::Flow(flow) = content else {
        return None;
    };
    let block = flow.sections.get(key.section)?.blocks.get(key.block)?;
    match block {
        crate::doc::Block::Heading { spans, .. }
        | crate::doc::Block::Paragraph { spans }
        | crate::doc::Block::Quote { spans }
        | crate::doc::Block::ListItem { spans, .. }
        | crate::doc::Block::Code { spans, .. } => link_at_spans(spans, offset),
        crate::doc::Block::Table { .. }
        | crate::doc::Block::Image { .. }
        | crate::doc::Block::Rule => None,
    }
}

fn has_uri_scheme(href: &str) -> bool {
    let Some(index) = href.find(':') else {
        return false;
    };
    index > 1
        && href[..index]
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '+' | '-' | '.'))
}

fn find_sheet_for_location(sheets: &crate::doc::SheetDoc, location: &str) -> Option<usize> {
    let name = location
        .split_once('!')
        .map(|(name, _)| name)
        .unwrap_or(location)
        .trim()
        .trim_matches('\'')
        .replace("''", "'");
    let lower = name.to_lowercase();
    sheets
        .sheets
        .iter()
        .position(|sheet| sheet.name.to_lowercase() == lower)
}

fn push_flow_selection_slice(
    out: &mut String,
    key: FlowKey,
    text: &str,
    start: FlowPoint,
    end: FlowPoint,
) {
    let mut from = if key == start.key {
        start.offset.min(text.len())
    } else {
        0
    };
    while from > 0 && !text.is_char_boundary(from) {
        from -= 1;
    }
    let mut to = if key == end.key {
        end.offset.min(text.len())
    } else {
        text.len()
    };
    while to > 0 && !text.is_char_boundary(to) {
        to -= 1;
    }
    if from < to {
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&text[from..to]);
    }
}

fn copy_flow_range_text(content: &crate::doc::Content, start: FlowPoint, end: FlowPoint) -> String {
    let mut out = String::new();
    let mut scratch = String::new();
    match content {
        crate::doc::Content::Flow(flow) => {
            if flow.sections.is_empty() || start.key > end.key {
                return out;
            }
            let max_sec = end.key.section.min(flow.sections.len().saturating_sub(1));
            for (section_index, section) in flow
                .sections
                .iter()
                .enumerate()
                .take(max_sec.saturating_add(1))
                .skip(start.key.section)
            {
                let min_b = if section_index == start.key.section {
                    start.key.block
                } else {
                    0
                };
                let max_b = if section_index == end.key.section {
                    end.key.block.min(section.blocks.len().saturating_sub(1))
                } else {
                    section.blocks.len().saturating_sub(1)
                };
                if section.blocks.is_empty() || min_b > max_b {
                    continue;
                }
                for (block_index, block) in section
                    .blocks
                    .iter()
                    .enumerate()
                    .take(max_b.saturating_add(1))
                    .skip(min_b)
                {
                    let base_key = FlowKey {
                        section: section_index,
                        block: block_index,
                        sub: 0,
                    };
                    match block {
                        crate::doc::Block::Heading { spans, .. }
                        | crate::doc::Block::Paragraph { spans }
                        | crate::doc::Block::Quote { spans }
                        | crate::doc::Block::ListItem { spans, .. } => {
                            if base_key < start.key || base_key > end.key {
                                continue;
                            }
                            scratch.clear();
                            crate::doc::push_spans_text(&mut scratch, spans);
                            if !scratch.is_empty() {
                                push_flow_selection_slice(&mut out, base_key, &scratch, start, end);
                            }
                        }
                        crate::doc::Block::Code { text, .. } => {
                            if base_key >= start.key && base_key <= end.key && !text.is_empty() {
                                push_flow_selection_slice(&mut out, base_key, text, start, end);
                            }
                        }
                        crate::doc::Block::Image { caption, .. } => {
                            if base_key >= start.key
                                && base_key <= end.key
                                && let Some(caption) =
                                    caption.as_ref().filter(|c| !c.trim().is_empty())
                            {
                                push_flow_selection_slice(&mut out, base_key, caption, start, end);
                            }
                        }
                        crate::doc::Block::Table { header, rows } => {
                            for (column, text) in
                                header.iter().enumerate().take(MAX_FLOW_TABLE_COLUMNS)
                            {
                                let key = FlowKey {
                                    section: section_index,
                                    block: block_index,
                                    sub: 1 + column,
                                };
                                if key >= start.key && key <= end.key && !text.is_empty() {
                                    push_flow_selection_slice(&mut out, key, text, start, end);
                                }
                            }
                            for (row_index, row) in rows.iter().enumerate() {
                                for (column, text) in
                                    row.iter().enumerate().take(MAX_FLOW_TABLE_COLUMNS)
                                {
                                    let key = FlowKey {
                                        section: section_index,
                                        block: block_index,
                                        sub: 1 + (row_index + 1) * MAX_FLOW_TABLE_COLUMNS + column,
                                    };
                                    if key >= start.key && key <= end.key && !text.is_empty() {
                                        push_flow_selection_slice(&mut out, key, text, start, end);
                                    }
                                }
                            }
                        }
                        crate::doc::Block::Rule => {}
                    }
                }
            }
        }
        crate::doc::Content::Fixed(fixed) if fixed.kind == crate::doc::FixedKind::Slides => {
            if fixed.slides.is_empty() || start.key > end.key {
                return out;
            }
            let max_slide = end.key.section.min(fixed.slides.len().saturating_sub(1));
            for (slide_index, slide) in fixed
                .slides
                .iter()
                .enumerate()
                .take(max_slide.saturating_add(1))
                .skip(start.key.section)
            {
                if !slide.title.is_empty() {
                    let key = FlowKey {
                        section: slide_index,
                        block: 0,
                        sub: 0,
                    };
                    if key >= start.key && key <= end.key {
                        push_flow_selection_slice(&mut out, key, &slide.title, start, end);
                    }
                }
                if let Some(subtitle) = &slide.subtitle
                    && !subtitle.is_empty()
                {
                    let key = FlowKey {
                        section: slide_index,
                        block: 1,
                        sub: 0,
                    };
                    if key >= start.key && key <= end.key {
                        push_flow_selection_slice(&mut out, key, subtitle, start, end);
                    }
                }
                for (line_index, line) in slide.lines.iter().take(MAX_SLIDE_LINES).enumerate() {
                    if !line.is_empty() {
                        let key = FlowKey {
                            section: slide_index,
                            block: 2 + line_index,
                            sub: 0,
                        };
                        if key >= start.key && key <= end.key {
                            push_flow_selection_slice(&mut out, key, line, start, end);
                        }
                    }
                }
            }
        }
        _ => {}
    }
    out
}

fn first_block_in_flow_block(
    section: usize,
    block_index: usize,
    block: &crate::doc::Block,
) -> Option<FlowKey> {
    match block {
        crate::doc::Block::Heading { spans, .. }
        | crate::doc::Block::Paragraph { spans }
        | crate::doc::Block::Quote { spans }
        | crate::doc::Block::ListItem { spans, .. } => {
            spans.iter().any(|s| !s.text.is_empty()).then_some(FlowKey {
                section,
                block: block_index,
                sub: 0,
            })
        }
        crate::doc::Block::Code { text, .. } => (!text.is_empty()).then_some(FlowKey {
            section,
            block: block_index,
            sub: 0,
        }),
        crate::doc::Block::Image { caption, .. } => caption
            .as_ref()
            .is_some_and(|c| !c.trim().is_empty())
            .then_some(FlowKey {
                section,
                block: block_index,
                sub: 0,
            }),
        crate::doc::Block::Table { header, rows } => {
            for (col, text) in header.iter().enumerate().take(MAX_FLOW_TABLE_COLUMNS) {
                if !text.is_empty() {
                    return Some(FlowKey {
                        section,
                        block: block_index,
                        sub: 1 + col,
                    });
                }
            }
            for (row_index, row) in rows.iter().enumerate() {
                for (col, text) in row.iter().enumerate().take(MAX_FLOW_TABLE_COLUMNS) {
                    if !text.is_empty() {
                        return Some(FlowKey {
                            section,
                            block: block_index,
                            sub: 1 + (row_index + 1) * MAX_FLOW_TABLE_COLUMNS + col,
                        });
                    }
                }
            }
            None
        }
        crate::doc::Block::Rule => None,
    }
}

fn last_block_in_flow_block(
    section: usize,
    block_index: usize,
    block: &crate::doc::Block,
) -> Option<(FlowKey, usize)> {
    match block {
        crate::doc::Block::Heading { spans, .. }
        | crate::doc::Block::Paragraph { spans }
        | crate::doc::Block::Quote { spans }
        | crate::doc::Block::ListItem { spans, .. } => {
            let len: usize = spans.iter().map(|s| s.text.len()).sum();
            (len > 0).then_some((
                FlowKey {
                    section,
                    block: block_index,
                    sub: 0,
                },
                len,
            ))
        }
        crate::doc::Block::Code { text, .. } => (!text.is_empty()).then_some((
            FlowKey {
                section,
                block: block_index,
                sub: 0,
            },
            text.len(),
        )),
        crate::doc::Block::Image { caption, .. } => {
            caption.as_ref().filter(|c| !c.trim().is_empty()).map(|c| {
                (
                    FlowKey {
                        section,
                        block: block_index,
                        sub: 0,
                    },
                    c.len(),
                )
            })
        }
        crate::doc::Block::Table { header, rows } => {
            for (row_index, row) in rows.iter().enumerate().rev() {
                let take = row.len().min(MAX_FLOW_TABLE_COLUMNS);
                for (col, text) in row[..take].iter().enumerate().rev() {
                    if !text.is_empty() {
                        return Some((
                            FlowKey {
                                section,
                                block: block_index,
                                sub: 1 + (row_index + 1) * MAX_FLOW_TABLE_COLUMNS + col,
                            },
                            text.len(),
                        ));
                    }
                }
            }
            let take = header.len().min(MAX_FLOW_TABLE_COLUMNS);
            for (col, text) in header[..take].iter().enumerate().rev() {
                if !text.is_empty() {
                    return Some((
                        FlowKey {
                            section,
                            block: block_index,
                            sub: 1 + col,
                        },
                        text.len(),
                    ));
                }
            }
            None
        }
        crate::doc::Block::Rule => None,
    }
}

fn flow_selection_bounds(
    content: &crate::doc::Content,
    section_only: Option<usize>,
) -> Option<(FlowKey, FlowKey, usize)> {
    match content {
        crate::doc::Content::Flow(flow) => {
            let first = flow.sections.iter().enumerate().find_map(|(si, sec)| {
                sec.blocks
                    .iter()
                    .enumerate()
                    .find_map(|(bi, b)| first_block_in_flow_block(si, bi, b))
            })?;
            let (last_key, last_len) =
                flow.sections
                    .iter()
                    .enumerate()
                    .rev()
                    .find_map(|(si, sec)| {
                        sec.blocks
                            .iter()
                            .enumerate()
                            .rev()
                            .find_map(|(bi, b)| last_block_in_flow_block(si, bi, b))
                    })?;
            Some((first, last_key, last_len))
        }
        crate::doc::Content::Fixed(fixed) if fixed.kind == crate::doc::FixedKind::Slides => {
            let range = match section_only {
                Some(idx) if idx < fixed.slides.len() => idx..idx + 1,
                Some(_) => return None,
                None => 0..fixed.slides.len(),
            };
            let first = range.clone().find_map(|si| {
                let slide = &fixed.slides[si];
                if !slide.title.is_empty() {
                    return Some(FlowKey {
                        section: si,
                        block: 0,
                        sub: 0,
                    });
                }
                if slide.subtitle.as_ref().is_some_and(|s| !s.is_empty()) {
                    return Some(FlowKey {
                        section: si,
                        block: 1,
                        sub: 0,
                    });
                }
                slide
                    .lines
                    .iter()
                    .take(MAX_SLIDE_LINES)
                    .enumerate()
                    .find_map(|(li, line)| {
                        (!line.is_empty()).then_some(FlowKey {
                            section: si,
                            block: 2 + li,
                            sub: 0,
                        })
                    })
            })?;
            let (last_key, last_len) = range.rev().find_map(|si| {
                let slide = &fixed.slides[si];
                let take = slide.lines.len().min(MAX_SLIDE_LINES);
                for (li, line) in slide.lines[..take].iter().enumerate().rev() {
                    if !line.is_empty() {
                        return Some((
                            FlowKey {
                                section: si,
                                block: 2 + li,
                                sub: 0,
                            },
                            line.len(),
                        ));
                    }
                }
                if let Some(sub) = slide.subtitle.as_ref().filter(|s| !s.is_empty()) {
                    return Some((
                        FlowKey {
                            section: si,
                            block: 1,
                            sub: 0,
                        },
                        sub.len(),
                    ));
                }
                if !slide.title.is_empty() {
                    return Some((
                        FlowKey {
                            section: si,
                            block: 0,
                            sub: 0,
                        },
                        slide.title.len(),
                    ));
                }
                None
            })?;
            Some((first, last_key, last_len))
        }
        _ => None,
    }
}

pub(crate) const MARKDOWN_BASE_FONT_SIZE: f32 = 14.5;
pub(crate) const MARKDOWN_LINE_HEIGHT: f32 = 1.55;

pub(crate) type FlowLayoutKey = (u32, u32, u32, u32, u8, u8);

pub(crate) fn base_flow_column_width(
    settings: &crate::model::ReaderSettings,
    viewport_width: f32,
) -> f32 {
    settings.text_width.min((viewport_width - 100.0).max(360.0))
}

pub(crate) fn base_markdown_column_width(viewport_width: f32) -> f32 {
    let available = (viewport_width - 64.0).max(320.0);
    (viewport_width * 0.82).clamp(680.0, 1240.0).min(available)
}

pub(crate) fn flow_column_width(
    settings: &crate::model::ReaderSettings,
    format: Format,
    zoom: f32,
    viewport_width: f32,
) -> f32 {
    match format {
        Format::Source => (viewport_width * 0.93).max(240.0),
        Format::Markdown => {
            let base = base_markdown_column_width(viewport_width);
            let scale = zoom.clamp(MIN_READER_ZOOM, MAX_READER_ZOOM);
            (base * scale).max(200.0)
        }
        _ => base_flow_column_width(settings, viewport_width),
    }
}

pub(crate) fn flow_layout_key(
    settings: &crate::model::ReaderSettings,
    format: Format,
    zoom: f32,
    viewport_width: f32,
) -> FlowLayoutKey {
    let col_w = flow_column_width(settings, format, zoom, viewport_width);
    let (primary_font, line_ratio) = match format {
        Format::Source => (
            settings.code_font_size.clamp(
                crate::model::MIN_CODE_FONT_SIZE,
                crate::model::MAX_CODE_FONT_SIZE,
            ),
            1.58,
        ),
        Format::Markdown => (
            MARKDOWN_BASE_FONT_SIZE * zoom.clamp(MIN_READER_ZOOM, MAX_READER_ZOOM),
            MARKDOWN_LINE_HEIGHT,
        ),
        _ => (settings.font_size, settings.line_height),
    };
    let extra = match format {
        Format::Markdown => zoom.clamp(MIN_READER_ZOOM, MAX_READER_ZOOM),
        _ => 1.0,
    };
    (
        col_w.to_bits(),
        primary_font.to_bits(),
        extra.to_bits(),
        line_ratio.to_bits(),
        settings.font as u8,
        format as u8,
    )
}

fn source_scroll_max_x(reader: &ReaderState) -> Option<f32> {
    let visible_range = match &reader.doc.content {
        crate::doc::Content::Flow(flow) => {
            let virtualize = flow.sections.len() > FLOW_VIRTUALIZE_THRESHOLD
                && reader.flow_heights_measured
                && reader.flow_section_heights.len() == flow.sections.len();
            virtualize.then(|| {
                let scroll_y = (-reader.scroll.offset().y.as_f32()).max(0.0);
                let viewport_h = reader.viewport_size.height.as_f32().max(280.0);
                flow_visible_window(&reader.flow_section_heights, scroll_y, viewport_h)
            })
        }
        _ => None,
    };
    let mut found = false;
    let mut max_x = 0.0_f32;
    for (&(section, _), handle) in &reader.code_scrolls {
        if visible_range.is_some_and(|(start, end)| section < start || section > end) {
            continue;
        }
        if handle.bounds().size.width.as_f32() > 1.0 {
            found = true;
            max_x = max_x.max(handle.max_offset().x.as_f32().max(0.0));
        }
    }
    found.then_some(max_x)
}

pub(crate) fn flow_visible_window(
    heights: &[f32],
    scroll_y: f32,
    viewport_h: f32,
) -> (usize, usize) {
    if heights.is_empty() {
        return (0, 0);
    }
    let overscan = viewport_h.max(280.0);
    let win_top = (scroll_y - overscan).max(0.0);
    let win_bottom = scroll_y + viewport_h.max(280.0) + overscan;
    let mut y = 0.0f32;
    let mut start = None;
    let mut end = 0usize;
    for (idx, &h) in heights.iter().enumerate() {
        let top = y;
        let bottom = y + h.max(0.0);
        y = bottom;
        if bottom >= win_top && top <= win_bottom {
            if start.is_none() {
                start = Some(idx);
            }
            end = idx;
        } else if top > win_bottom {
            break;
        }
    }
    match start {
        Some(s) => (s, end),
        None => {
            let last = heights.len() - 1;
            (last, last)
        }
    }
}

#[derive(Clone)]
pub(crate) struct Toast {
    pub id: u64,
    pub message: String,
    pub error: bool,
}

#[derive(Default)]
pub(crate) struct ImportState {
    pub busy: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct LibraryStats {
    pub all: usize,
    pub reading: usize,
    pub favorites: usize,
    pub unique_authors: usize,
    pub unique_formats: usize,
}

struct LibraryStatsCache {
    revision: u64,
    lang: Language,
    stats: LibraryStats,
}

#[derive(PartialEq, Eq)]
struct FilteredBooksKey {
    revision: u64,
    nav: NavSection,
    format_filter: Option<Format>,
    author_filter: Option<String>,
    sort: crate::model::SortMode,
    lang: Language,
    query: String,
}

struct FilteredBooksCache {
    key: FilteredBooksKey,
    indices: Rc<Vec<usize>>,
}

#[derive(Clone)]
pub(crate) struct AuthorSummary {
    pub author: String,
    pub count: usize,
    pub titles: Vec<String>,
}

struct AuthorsCache {
    revision: u64,
    lang: Language,
    authors: Rc<Vec<AuthorSummary>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FolderSubdir {
    pub name: String,
    pub path: PathBuf,
    pub book_count: usize,
    pub subfolder_count: usize,
}

#[derive(Clone, Debug)]
pub(crate) struct FolderListing {
    pub subdirs: Vec<FolderSubdir>,
    pub books: Rc<Vec<usize>>,
}

struct FolderCountsCache {
    revision: u64,
    folders: Vec<PathBuf>,
    counts: Vec<(PathBuf, usize)>,
}

#[derive(PartialEq, Eq)]
struct FolderListingKey {
    revision: u64,
    dir: PathBuf,
    format_filter: Option<Format>,
    author_filter: Option<String>,
    sort: crate::model::SortMode,
    lang: Language,
    query: String,
}

struct FolderListingCache {
    key: FolderListingKey,
    listing: FolderListing,
}

pub struct IrisApp {
    pub(crate) library: Library,
    pub(crate) screen: Screen,
    pub(crate) nav: NavSection,
    pub(crate) format_filter: Option<Format>,
    pub(crate) author_filter: Option<String>,
    pub(crate) folder_root: Option<PathBuf>,
    pub(crate) folder_current: Option<PathBuf>,
    pub(crate) library_search: Entity<TextField>,
    pub(crate) reader_search: Entity<TextField>,
    pub(crate) accent_hex: Entity<TextField>,
    last_library_query: String,
    pub(crate) focus_handle: FocusHandle,
    pub(crate) library_scroll: ScrollHandle,
    pub(crate) library_list_scroll: gpui::UniformListScrollHandle,
    pub(crate) library_scrollbar_drag: Rc<RefCell<Option<f32>>>,
    pub(crate) reader: Option<ReaderState>,
    pub(crate) loading_book: Option<u64>,
    pub(crate) reader_panel: ReaderPanel,
    pub(crate) reader_panel_display: ReaderPanel,
    pub(crate) reader_panel_anim: ModalSpring,
    pub(crate) book_menu: Option<u64>,
    pub(crate) hovered_book: Option<u64>,
    pub(crate) settings_open: bool,
    pub(crate) settings_anim: ModalSpring,
    pub(crate) toast: Option<Toast>,
    pub(crate) cover_queue: VecDeque<u64>,
    pub(crate) cover_queued: HashSet<u64>,
    pub(crate) cover_in_flight: bool,
    pub(crate) metadata_in_flight: bool,
    pub(crate) path_refresh_in_flight: bool,
    pub(crate) library_revision: u64,
    stats_cache: Option<LibraryStatsCache>,
    filtered_cache: Option<FilteredBooksCache>,
    authors_cache: Option<AuthorsCache>,
    folder_counts_cache: Option<FolderCountsCache>,
    folder_listing_cache: Option<FolderListingCache>,
    save_pending: bool,
    save_scheduled: bool,
    save_in_flight: bool,
    pub(crate) page_jobs: HashSet<(u64, PageKey)>,
    pub(crate) page_queue: VecDeque<PageJob>,
    pub(crate) page_workers: usize,
    pub(crate) pdf_scheduler: crate::pdf_scheduler::PdfScheduler,
    pdf_pump_active: bool,
    pdf_velocity_reset_gen: u64,
    pending_disk_cache_cleanups: Vec<(u64, Vec<PathBuf>)>,
    reader_exit_generation: u64,
    pub(crate) backdrop_seed: u64,
    pub(crate) last_scale_factor: f32,
    pub(crate) last_viewport_size: gpui::Size<gpui::Pixels>,
    pub(crate) cover_image_cache: Entity<crate::ui::BoundedImageCache>,
    pub(crate) reader_image_cache: Entity<crate::ui::BoundedImageCache>,
    pub(crate) import: ImportState,
    pub(crate) next_toast_id: u64,
    pub(crate) _subscriptions: Vec<Subscription>,
}

fn horizontal_wheel_delta(shift: bool, dx: f32, delta: f32) -> Option<f32> {
    if shift || dx.abs() > delta.abs() || delta == 0.0 {
        Some((if dx != 0.0 { dx } else { delta }).clamp(-160.0, 160.0))
    } else {
        None
    }
}

fn scroll_handle_horizontally(handle: &ScrollHandle, h_delta: f32) -> bool {
    let max_x = handle.max_offset().x;
    if max_x <= px(0.5) || h_delta == 0.0 {
        return false;
    }
    let offset = handle.offset();
    let next_x = (offset.x + px(h_delta)).clamp(-max_x, px(0.0));
    handle.set_offset(point(next_x, offset.y));
    true
}

impl IrisApp {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let _ = ensure_dirs();
        let library = load_library();
        i18n::set_lang(library.settings.language);
        crate::ui::metrics::set_scale(library.settings.ui_scale);
        let palette = library.settings.theme.palette(library.settings.accent);
        let colors = field_colors(palette);
        let library_search = cx.new(|cx| {
            TextField::new(
                tr("Поиск по названию или автору", "Search by title or author"),
                colors,
                cx,
            )
        });
        let reader_search =
            cx.new(|cx| TextField::new(tr("Поиск по книге", "Search in book"), colors, cx));
        let accent_hex = cx.new(|cx| TextField::new("#RRGGBB", colors, cx));
        let library_sub = cx.observe(&library_search, |this, _, cx| {
            let query = this.library_search.read(cx).text();
            if this.last_library_query != query {
                this.last_library_query = query;
                this.reset_library_scroll();
                cx.notify();
            }
        });
        let reader_sub = cx.observe(&reader_search, |this, _, cx| {
            this.on_reader_query_changed(cx);
            cx.notify();
        });
        let accent_sub = cx.observe(&accent_hex, |this, _, cx| {
            let text = this.accent_hex.read(cx).text();
            if let Some(accent) = AccentColor::parse(&text)
                && accent != this.library.settings.accent
            {
                this.set_accent(accent, cx);
                return;
            }
            cx.notify();
        });
        let cover_image_cache = crate::ui::BoundedImageCache::new(160, 64 * 1024 * 1024, cx);
        let reader_image_cache = crate::ui::BoundedImageCache::new(16, 24 * 1024 * 1024, cx);

        Self {
            library,
            screen: Screen::Library,
            nav: NavSection::All,
            format_filter: None,
            author_filter: None,
            folder_root: None,
            folder_current: None,
            library_search,
            reader_search,
            accent_hex,
            last_library_query: String::new(),
            focus_handle: cx.focus_handle(),
            library_scroll: ScrollHandle::new(),
            library_list_scroll: gpui::UniformListScrollHandle::new(),
            library_scrollbar_drag: Rc::new(RefCell::new(None)),
            reader: None,
            loading_book: None,
            reader_panel: ReaderPanel::None,
            reader_panel_display: ReaderPanel::None,
            reader_panel_anim: ModalSpring::with_config(crate::ui::style::SIDEBAR_SPRING),
            book_menu: None,
            hovered_book: None,
            settings_open: false,
            settings_anim: ModalSpring::closed(),
            toast: None,
            cover_queue: VecDeque::new(),
            cover_queued: HashSet::new(),
            cover_in_flight: false,
            metadata_in_flight: false,
            path_refresh_in_flight: false,
            library_revision: 0,
            stats_cache: None,
            filtered_cache: None,
            authors_cache: None,
            folder_counts_cache: None,
            folder_listing_cache: None,
            save_pending: false,
            save_scheduled: false,
            save_in_flight: false,
            page_jobs: HashSet::new(),
            page_queue: VecDeque::new(),
            page_workers: 0,
            pdf_scheduler: crate::pdf_scheduler::PdfScheduler::new(),
            pdf_pump_active: false,
            pdf_velocity_reset_gen: 0,
            pending_disk_cache_cleanups: Vec::new(),
            reader_exit_generation: 0,
            backdrop_seed: crate::ui::backdrop::next_seed(),
            last_scale_factor: 1.0,
            last_viewport_size: gpui::size(gpui::px(1200.0), gpui::px(800.0)),
            cover_image_cache,
            reader_image_cache,
            import: ImportState::default(),
            next_toast_id: 1,
            _subscriptions: vec![library_sub, reader_sub, accent_sub],
        }
    }

    pub fn bootstrap(&mut self, cx: &mut Context<Self>) {
        self.refresh_book_paths_async(cx);
        self.enrich_metadata(cx);
    }

    pub(crate) fn refresh_book_paths_async(&mut self, cx: &mut Context<Self>) {
        if self.path_refresh_in_flight || self.library.books.is_empty() {
            return;
        }
        self.path_refresh_in_flight = true;
        let checks: Vec<(u64, PathBuf, Option<PathBuf>)> = self
            .library
            .books
            .iter()
            .map(|book| (book.id, book.path.clone(), book.cover.clone()))
            .collect();
        let task = cx.background_spawn(async move {
            checks
                .into_iter()
                .map(|(id, path, cover)| {
                    let missing = !path.exists();
                    let shrunk_cover = match cover.as_ref() {
                        Some(c) if c.exists() => {
                            if crate::doc::pdf::downscale_cover_if_oversized(
                                c,
                                crate::doc::pdf::COVER_MAX_DIM,
                            ) {
                                Some(c.clone())
                            } else {
                                None
                            }
                        }
                        _ => None,
                    };
                    let cover_valid = cover.is_some_and(|c| c.exists());
                    (id, missing, cover_valid, shrunk_cover)
                })
                .collect::<Vec<_>>()
        });
        cx.spawn(async move |this, cx| {
            let results = task.await;
            this.update(cx, |app, cx| {
                app.path_refresh_in_flight = false;
                let mut index_by_id = HashMap::with_capacity(app.library.books.len());
                for (ix, book) in app.library.books.iter().enumerate() {
                    index_by_id.insert(book.id, ix);
                }
                let mut changed = false;
                for (id, missing, cover_valid, shrunk_cover) in results {
                    let Some(&ix) = index_by_id.get(&id) else {
                        continue;
                    };
                    let book = &mut app.library.books[ix];
                    if book.missing != missing {
                        book.missing = missing;
                        changed = true;
                    }
                    if book.cover.is_some() && !cover_valid {
                        book.cover = None;
                        changed = true;
                    }
                    if let Some(cover_path) = shrunk_cover {
                        app.cover_image_cache.update(cx, |cache, cx| {
                            cache.evict_resource(&gpui::Resource::from(cover_path), cx);
                        });
                    }
                    if !book.missing
                        && matches!(book.format, Format::Pdf | Format::Djvu)
                        && book.cover.is_none()
                        && app.cover_queued.insert(book.id)
                    {
                        app.cover_queue.push_back(book.id);
                    }
                }
                if changed {
                    app.mark_library_dirty();
                    app.schedule_save(cx);
                }
                app.start_next_cover(cx);
                app.enrich_metadata(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn enrich_metadata(&mut self, cx: &mut Context<Self>) {
        if self.metadata_in_flight {
            return;
        }
        let jobs: Vec<(u64, PathBuf)> = self
            .library
            .books
            .iter()
            .filter(|book| !book.meta_enriched && !book.missing)
            .map(|book| (book.id, book.path.clone()))
            .collect();
        if jobs.is_empty() {
            return;
        }
        self.metadata_in_flight = true;
        let task = cx.background_spawn(async move {
            jobs.into_iter()
                .filter(|(_, path)| path.exists())
                .map(|(id, path)| (id, crate::doc::probe_book(&path)))
                .collect::<Vec<_>>()
        });
        cx.spawn(async move |this, cx| {
            let results = task.await;
            this.update(cx, |app, cx| {
                app.metadata_in_flight = false;
                if results.is_empty() {
                    return;
                }
                let mut index_by_id = HashMap::with_capacity(app.library.books.len());
                for (ix, book) in app.library.books.iter().enumerate() {
                    index_by_id.insert(book.id, ix);
                }
                let mut changed = false;
                for (id, probe) in results {
                    let Some(&index) = index_by_id.get(&id) else {
                        continue;
                    };
                    let book = &mut app.library.books[index];
                    if let Some(title) = probe.title.filter(|title| !title.trim().is_empty()) {
                        book.title = title;
                    }
                    if let Some(author) = probe.author.filter(|author| !author.trim().is_empty()) {
                        book.author = author;
                    }
                    if let Some(pages) = probe.pages {
                        book.total_pages = pages;
                    }
                    book.meta_enriched = true;
                    changed = true;
                }
                if changed {
                    app.mark_library_dirty();
                    app.schedule_save(cx);
                    app.enrich_metadata(cx);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn palette(&self) -> Palette {
        self.library
            .settings
            .theme
            .palette(self.library.settings.accent)
    }

    /// Current interface language.
    pub(crate) fn lang(&self) -> Language {
        self.library.settings.language
    }

    /// Applies a new interface language and refreshes field placeholders.
    pub(crate) fn set_language(&mut self, lang: Language, cx: &mut Context<Self>) {
        self.library.settings.language = lang;
        i18n::set_lang(lang);
        self.library_search.update(cx, |field, cx| {
            field.set_placeholder(
                tr("Поиск по названию или автору", "Search by title or author"),
                cx,
            )
        });
        self.reader_search.update(cx, |field, cx| {
            field.set_placeholder(tr("Поиск по книге", "Search in book"), cx)
        });
        self.schedule_save(cx);
        cx.notify();
    }

    /// Applies a new UI scale. Document content and zoom are unaffected.
    pub(crate) fn set_ui_scale(&mut self, scale: f32, cx: &mut Context<Self>) {
        self.library.settings.ui_scale = scale.clamp(0.75, 1.45);
        crate::ui::metrics::set_scale(self.library.settings.ui_scale);
        self.schedule_save(cx);
        cx.notify();
    }

    fn refresh_field_colors(&mut self, cx: &mut Context<Self>) {
        let colors = field_colors(self.palette());
        self.library_search
            .update(cx, |field, cx| field.set_colors(colors, cx));
        self.reader_search
            .update(cx, |field, cx| field.set_colors(colors, cx));
        self.accent_hex
            .update(cx, |field, cx| field.set_colors(colors, cx));
    }

    /// Applies a new accent colour and refreshes palette-aware fields.
    pub(crate) fn set_accent(&mut self, accent: AccentColor, cx: &mut Context<Self>) {
        self.library.settings.accent = accent;
        self.refresh_field_colors(cx);
        self.schedule_save(cx);
        cx.notify();
    }

    /// Opens the global preferences dialog.
    pub(crate) fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_presentation() {
            self.exit_presentation(window, cx);
        }
        let accent = self.library.settings.accent;
        self.accent_hex
            .update(cx, |field, cx| field.set_text(accent.to_hex(), window, cx));
        self.settings_open = true;
        self.book_menu = None;
        self.hovered_book = None;
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    /// Closes the global preferences dialog.
    pub(crate) fn close_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings_open = false;
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    pub(crate) fn mark_library_dirty(&mut self) {
        self.library_revision = self.library_revision.wrapping_add(1);
    }

    pub(crate) fn reset_library_scroll(&self) {
        self.library_scroll.set_offset(point(px(0.), px(0.)));
        self.library_list_scroll
            .0
            .borrow()
            .base_handle
            .set_offset(point(px(0.), px(0.)));
        *self.library_scrollbar_drag.borrow_mut() = None;
    }

    pub(crate) fn save(&self) {
        if let Err(err) = save_library(&self.library) {
            eprintln!("iris: failed to save library: {err}");
        }
    }

    pub(crate) fn schedule_save(&mut self, cx: &mut Context<Self>) {
        self.save_pending = true;
        if self.save_scheduled || self.save_in_flight {
            return;
        }
        self.save_scheduled = true;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(500))
                .await;
            let snapshot = this
                .update(cx, |app, _| {
                    app.save_scheduled = false;
                    if app.save_pending && !app.save_in_flight {
                        app.save_pending = false;
                        app.save_in_flight = true;
                        Some(app.library.clone())
                    } else {
                        None
                    }
                })
                .ok()
                .flatten();
            let Some(library) = snapshot else {
                return;
            };
            let task = cx.background_spawn(async move {
                if let Err(err) = save_library(&library) {
                    eprintln!("iris: failed to save library: {err}");
                }
            });
            task.await;
            let _ = this.update(cx, |app, cx| {
                app.save_in_flight = false;
                if app.save_pending {
                    app.schedule_save(cx);
                }
            });
        })
        .detach();
    }

    pub(crate) fn toast(
        &mut self,
        message: impl Into<String>,
        error: bool,
        cx: &mut Context<Self>,
    ) {
        let id = self.next_toast_id;
        self.next_toast_id += 1;
        self.toast = Some(Toast {
            id,
            message: message.into(),
            error,
        });
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(4600))
                .await;
            this.update(cx, |app, cx| {
                if app.toast.as_ref().is_some_and(|toast| toast.id == id) {
                    app.toast = None;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn set_theme(&mut self, kind: ThemeKind, cx: &mut Context<Self>) {
        self.library.settings.theme = kind;
        self.refresh_field_colors(cx);
        self.schedule_save(cx);
        cx.notify();
    }

    pub(crate) fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.library.sidebar_hidden = !self.library.sidebar_hidden;
        self.schedule_save(cx);
        cx.notify();
    }

    pub(crate) fn book_by_id(&self, id: u64) -> Option<&Book> {
        self.library.books.iter().find(|book| book.id == id)
    }

    pub(crate) fn book_index(&self, id: u64) -> Option<usize> {
        self.library.books.iter().position(|book| book.id == id)
    }

    pub(crate) fn start_next_cover(&mut self, cx: &mut Context<Self>) {
        if self.cover_in_flight {
            return;
        }
        while let Some(id) = self.cover_queue.pop_front() {
            self.cover_queued.remove(&id);
            let Some(book) = self.book_by_id(id) else {
                continue;
            };
            if book.missing || book.cover.is_some() {
                continue;
            }
            let path = book.path.clone();
            let format = book.format;
            self.cover_in_flight = true;
            let task = cx.background_spawn(async move {
                if !path.exists() {
                    return (id, None, true);
                }
                let cover = match format {
                    Format::Pdf => crate::doc::pdf::render_cover(&path).ok(),
                    Format::Djvu => crate::doc::djvu::render_cover(&path).ok(),
                    _ => None,
                };
                (id, cover, false)
            });
            cx.spawn(async move |this, cx| {
                let (id, cover, is_missing) = task.await;
                this.update(cx, |app, cx| {
                    app.cover_in_flight = false;
                    let mut changed = false;
                    let mut dirty = false;
                    if let Some(index) = app.book_index(id) {
                        let book = &mut app.library.books[index];
                        if book.missing != is_missing {
                            book.missing = is_missing;
                            dirty = true;
                            changed = true;
                        }
                        if let Some(cover) = cover {
                            book.cover = Some(cover);
                            changed = true;
                        }
                    }
                    if dirty {
                        app.mark_library_dirty();
                    }
                    if changed {
                        app.schedule_save(cx);
                        cx.notify();
                    }
                    app.start_next_cover(cx);
                })
                .ok();
            })
            .detach();
            return;
        }
    }

    pub(crate) fn library_stats(&mut self) -> LibraryStats {
        let lang = self.lang();
        if let Some(cache) = &self.stats_cache
            && cache.revision == self.library_revision
            && cache.lang == lang
        {
            return cache.stats;
        }
        let books = &self.library.books;
        let all = books.len();
        let mut reading = 0usize;
        let mut favorites = 0usize;
        let mut authors = HashSet::new();
        let mut has_unknown_author = false;
        let mut formats = HashSet::new();
        let mut buf = String::new();
        for book in books {
            if book.is_reading() {
                reading += 1;
            }
            if book.favorite {
                favorites += 1;
            }
            formats.insert(book.format);
            let trimmed = book.author.trim();
            if trimmed.is_empty() {
                has_unknown_author = true;
            } else {
                buf.clear();
                push_lowercase(&mut buf, trimmed);
                if !authors.contains(buf.as_str()) {
                    authors.insert(buf.clone());
                }
            }
        }
        let unique_authors = authors.len() + usize::from(has_unknown_author);
        let stats = LibraryStats {
            all,
            reading,
            favorites,
            unique_authors,
            unique_formats: formats.len(),
        };
        self.stats_cache = Some(LibraryStatsCache {
            revision: self.library_revision,
            lang,
            stats,
        });
        stats
    }

    pub(crate) fn authors_summary_cached(&mut self) -> Rc<Vec<AuthorSummary>> {
        let lang = self.lang();
        if let Some(cache) = &self.authors_cache
            && cache.revision == self.library_revision
            && cache.lang == lang
        {
            return cache.authors.clone();
        }
        let unknown = tr("Автор не указан", "Unknown author");
        let mut map: HashMap<String, usize> = HashMap::new();
        let mut authors: Vec<AuthorSummary> = Vec::new();
        for book in &self.library.books {
            let trimmed = book.author.trim();
            let key = if trimmed.is_empty() { unknown } else { trimmed };
            if let Some(&idx) = map.get(key) {
                let entry = &mut authors[idx];
                entry.count += 1;
                if entry.titles.len() < 3 && !entry.titles.contains(&book.title) {
                    entry.titles.push(book.title.clone());
                }
            } else {
                let idx = authors.len();
                map.insert(key.to_string(), idx);
                authors.push(AuthorSummary {
                    author: key.to_string(),
                    count: 1,
                    titles: vec![book.title.clone()],
                });
            }
        }
        let mut lower_names: Vec<String> = Vec::with_capacity(authors.len());
        for entry in &authors {
            let mut lower = String::with_capacity(entry.author.len());
            push_lowercase(&mut lower, &entry.author);
            lower_names.push(lower);
        }
        let mut order: Vec<usize> = (0..authors.len()).collect();
        order.sort_by(|&a, &b| {
            authors[b]
                .count
                .cmp(&authors[a].count)
                .then_with(|| lower_names[a].cmp(&lower_names[b]))
        });
        let sorted: Vec<AuthorSummary> = order.into_iter().map(|i| authors[i].clone()).collect();
        let rc = Rc::new(sorted);
        self.authors_cache = Some(AuthorsCache {
            revision: self.library_revision,
            lang,
            authors: rc.clone(),
        });
        rc
    }

    pub(crate) fn filtered_indices_cached(&mut self, query: &str) -> Rc<Vec<usize>> {
        let trimmed_query = query.trim();
        let lang = self.lang();
        if let Some(cache) = &self.filtered_cache
            && cache.key.revision == self.library_revision
            && cache.key.nav == self.nav
            && cache.key.format_filter == self.format_filter
            && cache.key.author_filter == self.author_filter
            && cache.key.sort == self.library.sort
            && cache.key.lang == lang
            && cache.key.query == trimmed_query
        {
            return cache.indices.clone();
        }
        let indices = Rc::new(self.filtered_indices(trimmed_query));
        self.filtered_cache = Some(FilteredBooksCache {
            key: FilteredBooksKey {
                revision: self.library_revision,
                nav: self.nav,
                format_filter: self.format_filter,
                author_filter: self.author_filter.clone(),
                sort: self.library.sort,
                lang,
                query: trimmed_query.to_string(),
            },
            indices: indices.clone(),
        });
        indices
    }

    pub(crate) fn filtered_indices(&self, query: &str) -> Vec<usize> {
        let mut query_lower = String::new();
        push_lowercase(&mut query_lower, query.trim());
        let lang = self.lang();
        let mut haystack = String::with_capacity(128);
        let mut indices: Vec<usize> = self
            .library
            .books
            .iter()
            .enumerate()
            .filter(|(_, book)| match self.nav {
                NavSection::All => true,
                NavSection::Reading => book.is_reading(),
                NavSection::Favorites => book.favorite,
                NavSection::Authors | NavSection::Formats => true,
                NavSection::Folder => self
                    .folder_current
                    .as_ref()
                    .is_some_and(|dir| book.path.starts_with(dir)),
            })
            .filter(|(_, book)| {
                self.format_filter
                    .is_none_or(|format| book.format == format)
            })
            .filter(|(_, book)| {
                self.author_filter
                    .as_ref()
                    .is_none_or(|author| book.author.eq_ignore_ascii_case(author))
            })
            .filter(|(_, book)| book_matches_query(book, &query_lower, lang, &mut haystack))
            .map(|(index, _)| index)
            .collect();

        sort_book_indices(&self.library.books, &mut indices, self.library.sort);
        indices
    }

    pub(crate) fn folder_book_counts_cached(&mut self) -> Vec<(PathBuf, usize)> {
        if let Some(cache) = &self.folder_counts_cache
            && cache.revision == self.library_revision
            && cache.folders == self.library.folders
        {
            return cache.counts.clone();
        }
        let counts: Vec<(PathBuf, usize)> = self
            .library
            .folders
            .iter()
            .map(|folder| {
                let count = self
                    .library
                    .books
                    .iter()
                    .filter(|book| book.path.starts_with(folder))
                    .count();
                (folder.clone(), count)
            })
            .collect();
        self.folder_counts_cache = Some(FolderCountsCache {
            revision: self.library_revision,
            folders: self.library.folders.clone(),
            counts: counts.clone(),
        });
        counts
    }

    pub(crate) fn folder_listing_cached(&mut self, dir: &Path, query: &str) -> FolderListing {
        let trimmed_query = query.trim();
        let lang = self.lang();
        if let Some(cache) = &self.folder_listing_cache
            && cache.key.revision == self.library_revision
            && cache.key.dir == dir
            && cache.key.format_filter == self.format_filter
            && cache.key.author_filter == self.author_filter
            && cache.key.sort == self.library.sort
            && cache.key.lang == lang
            && cache.key.query == trimmed_query
        {
            return cache.listing.clone();
        }
        let listing = Self::compute_folder_listing(
            &self.library.books,
            dir,
            self.format_filter,
            self.author_filter.as_deref(),
            self.library.sort,
            lang,
            trimmed_query,
        );
        self.folder_listing_cache = Some(FolderListingCache {
            key: FolderListingKey {
                revision: self.library_revision,
                dir: dir.to_path_buf(),
                format_filter: self.format_filter,
                author_filter: self.author_filter.clone(),
                sort: self.library.sort,
                lang,
                query: trimmed_query.to_string(),
            },
            listing: listing.clone(),
        });
        listing
    }

    pub(crate) fn compute_folder_listing(
        books: &[Book],
        dir: &Path,
        format_filter: Option<Format>,
        author_filter: Option<&str>,
        sort: crate::model::SortMode,
        lang: Language,
        query: &str,
    ) -> FolderListing {
        #[derive(Default)]
        struct SubdirAcc {
            book_count: usize,
            nested_dirs: HashSet<std::ffi::OsString>,
        }

        let mut query_lower = String::new();
        push_lowercase(&mut query_lower, query.trim());
        let mut haystack = String::with_capacity(128);
        let mut name_buf = String::with_capacity(64);
        let mut subdir_map: HashMap<std::ffi::OsString, SubdirAcc> = HashMap::new();
        let mut book_indices = Vec::new();

        for (index, book) in books.iter().enumerate() {
            let Ok(rel) = book.path.strip_prefix(dir) else {
                continue;
            };
            let mut comps = rel.components();
            let Some(std::path::Component::Normal(first)) = comps.next() else {
                continue;
            };
            let second = comps.next();
            let is_direct = second.is_none();
            if !is_direct {
                let acc = subdir_map.entry(first.to_os_string()).or_default();
                acc.book_count += 1;
                if comps.next().is_some()
                    && let Some(std::path::Component::Normal(nested)) = second
                {
                    acc.nested_dirs.insert(nested.to_os_string());
                }
            }

            if !is_direct && query_lower.is_empty() {
                continue;
            }
            if !format_filter.is_none_or(|format| book.format == format) {
                continue;
            }
            if !author_filter.is_none_or(|author| book.author.eq_ignore_ascii_case(author)) {
                continue;
            }
            if book_matches_query(book, &query_lower, lang, &mut haystack) {
                book_indices.push(index);
            }
        }

        let mut subdirs: Vec<FolderSubdir> = subdir_map
            .into_iter()
            .filter_map(|(os_name, acc)| {
                let name = os_name.to_string_lossy().to_string();
                if !query_lower.is_empty() {
                    name_buf.clear();
                    push_lowercase(&mut name_buf, &name);
                    if !name_buf.contains(&query_lower) {
                        return None;
                    }
                }
                Some(FolderSubdir {
                    name,
                    path: dir.join(&os_name),
                    book_count: acc.book_count,
                    subfolder_count: acc.nested_dirs.len(),
                })
            })
            .collect();

        let mut dir_keys: Vec<String> = Vec::with_capacity(subdirs.len());
        for entry in &subdirs {
            let mut key = String::with_capacity(entry.name.len());
            push_lowercase(&mut key, &entry.name);
            dir_keys.push(key);
        }
        let mut dir_order: Vec<usize> = (0..subdirs.len()).collect();
        dir_order.sort_by(|&a, &b| dir_keys[a].cmp(&dir_keys[b]).then_with(|| a.cmp(&b)));
        subdirs = dir_order.into_iter().map(|i| subdirs[i].clone()).collect();

        sort_book_indices(books, &mut book_indices, sort);
        FolderListing {
            subdirs,
            books: Rc::new(book_indices),
        }
    }

    pub(crate) fn folder_breadcrumbs(&self) -> Vec<(String, PathBuf)> {
        let Some(current) = &self.folder_current else {
            return Vec::new();
        };
        let root = self
            .folder_root
            .as_ref()
            .filter(|root| current.starts_with(root))
            .unwrap_or(current);
        let mut crumbs = vec![(folder_display_name(root), root.clone())];
        if let Ok(rel) = current.strip_prefix(root) {
            let mut acc = root.clone();
            for comp in rel.components() {
                if let std::path::Component::Normal(part) = comp {
                    acc.push(part);
                    crumbs.push((part.to_string_lossy().to_string(), acc.clone()));
                }
            }
        }
        crumbs
    }

    pub(crate) fn can_navigate_folder_up(&self) -> bool {
        if self.nav != NavSection::Folder {
            return false;
        }
        let (Some(root), Some(current)) = (&self.folder_root, &self.folder_current) else {
            return false;
        };
        current != root && current.starts_with(root)
    }

    pub(crate) fn open_folder_root(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
        self.nav = NavSection::Folder;
        self.folder_root = Some(folder.clone());
        self.folder_current = Some(folder);
        self.format_filter = None;
        self.author_filter = None;
        self.reset_library_scroll();
        cx.notify();
    }

    pub(crate) fn open_subfolder(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
        self.nav = NavSection::Folder;
        if self
            .folder_root
            .as_ref()
            .is_none_or(|root| !folder.starts_with(root))
        {
            self.folder_root = Some(folder.clone());
        }
        self.folder_current = Some(folder);
        self.reset_library_scroll();
        cx.notify();
    }

    pub(crate) fn navigate_folder_up(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.can_navigate_folder_up() {
            return false;
        }
        let Some(root) = self.folder_root.as_ref() else {
            return false;
        };
        let Some(parent) = self
            .folder_current
            .as_ref()
            .and_then(|current| current.parent())
        else {
            return false;
        };
        if !parent.starts_with(root) {
            return false;
        }
        self.folder_current = Some(parent.to_path_buf());
        self.reset_library_scroll();
        cx.notify();
        true
    }

    pub(crate) fn remove_folder_root(&mut self, folder: &Path, cx: &mut Context<Self>) {
        let prev = self.library.folders.len();
        self.library.folders.retain(|item| item != folder);
        if self.library.folders.len() == prev {
            return;
        }
        let removed = crate::model::remove_folder_books(&mut self.library.books, folder);
        if removed > 0 {
            self.mark_library_dirty();
            self.book_menu = None;
            self.hovered_book = None;
        }
        if self.nav == NavSection::Folder && self.folder_root.as_deref() == Some(folder) {
            self.nav = NavSection::All;
            self.folder_root = None;
            self.folder_current = None;
        }
        self.folder_counts_cache = None;
        self.folder_listing_cache = None;
        self.schedule_save(cx);
        cx.notify();
    }

    pub(crate) fn clear_filters(&mut self, cx: &mut Context<Self>) {
        self.format_filter = None;
        self.author_filter = None;
        self.folder_root = None;
        self.folder_current = None;
        self.nav = NavSection::All;
        self.reset_library_scroll();
        cx.notify();
    }

    pub(crate) fn set_nav(&mut self, nav: NavSection, cx: &mut Context<Self>) {
        self.nav = nav;
        if nav != NavSection::Folder {
            self.folder_root = None;
            self.folder_current = None;
        }
        self.format_filter = None;
        self.author_filter = None;
        self.reset_library_scroll();
        cx.notify();
    }

    pub(crate) fn open_book(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.book_index(id) else {
            return;
        };
        if !self.library.books[index].path.exists() {
            if !self.library.books[index].missing {
                self.library.books[index].missing = true;
                self.mark_library_dirty();
            }
            self.toast(
                tr("Файл книги не найден на диске", "Book file was not found"),
                true,
                cx,
            );
            self.book_menu = Some(id);
            return;
        }
        self.pending_disk_cache_cleanups
            .retain(|(pending_id, _)| *pending_id != id);
        self.book_menu = None;
        self.hovered_book = None;
        self.release_closed_document(window, cx);
        self.cover_image_cache.update(cx, |cache, cx| {
            cache.clear(window, cx);
        });
        self.last_scale_factor = window.scale_factor().clamp(1.0, 4.0);
        self.last_viewport_size = window.viewport_size();
        self.loading_book = Some(id);
        self.screen = Screen::Reader;
        self.flush_pending_disk_cache_cleanups(cx);
        self.focus_handle.focus(window, cx);
        let path = self.library.books[index].path.clone();
        let title = self.library.books[index].title.clone();
        let message = match self.lang() {
            Language::Ru => format!("Открываю «{title}»…"),
            Language::En => format!("Opening “{title}”…"),
        };
        self.toast(message, false, cx);
        let task = cx.background_spawn(async move { crate::doc::parse_document(&path) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |app, cx| app.finish_open(id, result, cx));
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn finish_open(
        &mut self,
        id: u64,
        result: Result<Document, String>,
        cx: &mut Context<Self>,
    ) {
        if self.loading_book != Some(id) {
            drop(result);
            trim_allocator_heap();
            return;
        }
        self.loading_book = None;
        let Some(index) = self.book_index(id) else {
            self.enter_library();
            return;
        };
        match result {
            Ok(doc) => {
                let book = &mut self.library.books[index];
                if !doc.title.trim().is_empty() {
                    book.title = doc.title.clone();
                }
                if !doc.author.trim().is_empty() {
                    book.author = doc.author.clone();
                }
                if let crate::doc::Content::Fixed(fixed) = &doc.content {
                    book.total_pages = fixed.page_count;
                    if book.page >= fixed.page_count {
                        book.page = 0;
                    }
                }
                if let crate::doc::Content::Sheets(sheets) = &doc.content {
                    book.total_pages = sheets.sheets.len();
                }
                book.mark_opened();
                book.missing = false;
                book.meta_enriched = true;
                let mut reader = ReaderState::new(book, doc);
                reader.scale_factor = self.last_scale_factor;
                reader.viewport_size = self.last_viewport_size;
                if self.library.settings.continuous
                    && matches!(reader.doc.content, crate::doc::Content::Fixed(_))
                    && reader.page > 0
                {
                    reader.pending_continuous_page = Some(reader.page);
                }
                self.reader_panel = ReaderPanel::None;
                self.reader_panel_display = ReaderPanel::None;
                self.reader_panel_anim.reset_closed();
                self.reader = Some(reader);
                self.screen = Screen::Reader;
                self.ensure_page_image(cx);
                self.ensure_page_words(cx);
                if self.reader.as_ref().is_some_and(|reader| {
                    matches!(reader.doc.content, crate::doc::Content::Fixed(_))
                }) {
                    self.schedule_center_page(cx);
                }
                self.mark_library_dirty();
                self.refresh_search_hits(cx);
                self.schedule_save(cx);
                self.toast = None;
                if self
                    .reader
                    .as_ref()
                    .is_some_and(|reader| reader.pending_scroll.is_some())
                {
                    let restore_book_id = id;
                    cx.spawn(async move |this, cx| {
                        cx.background_executor()
                            .timer(Duration::from_millis(90))
                            .await;
                        this.update(cx, |app, cx| {
                            if let Some(reader) = app.reader.as_mut()
                                && reader.book_id == restore_book_id
                                && !reader.restored
                                && let Some(fraction) = reader.pending_scroll
                            {
                                let max = reader.scroll.max_offset().y;
                                if max > px(0.) {
                                    reader
                                        .scroll
                                        .set_offset(point(px(0.), -max * fraction.clamp(0.0, 1.0)));
                                    reader.restored = true;
                                }
                            }
                            cx.notify();
                        })
                        .ok();
                    })
                    .detach();
                }
                cx.notify();
            }
            Err(err) => {
                self.enter_library();
                self.reader = None;
                self.toast(err, true, cx);
                cx.notify();
            }
        }
    }

    fn enter_library(&mut self) {
        self.screen = Screen::Library;
        self.backdrop_seed = crate::ui::backdrop::next_seed();
    }

    pub(crate) fn back_to_library(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.release_closed_document(window, cx);
        self.loading_book = None;
        self.enter_library();
        self.reader_exit_generation = self.reader_exit_generation.wrapping_add(1);
        let exit_gen = self.reader_exit_generation;
        self.flush_pending_disk_cache_cleanups(cx);
        self.focus_handle.focus(window, cx);
        self.schedule_save(cx);
        cx.spawn(async move |this, cx| {
            // Wait one frame interval so GPUI swaps out the reader frame's painted_images,
            // allowing `reap_dropped_images` + `malloc_trim` to release the last page textures.
            cx.background_executor()
                .timer(Duration::from_millis(80))
                .await;
            this.update(cx, |app, cx| {
                if app.reader.is_none()
                    && app.loading_book.is_none()
                    && app.reader_exit_generation == exit_gen
                {
                    app.flush_pending_disk_cache_cleanups(cx);
                    trim_allocator_heap();
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn sync_progress(&mut self) {
        let Some(reader) = self.reader.as_ref() else {
            return;
        };
        let Some(index) = self.book_index(reader.book_id) else {
            return;
        };
        let mode = self.effective_spread_mode(reader);
        let (progress, page) = compute_progress(reader, mode);
        let book = &mut self.library.books[index];
        let changed = (book.progress - progress).abs() > f32::EPSILON
            || book.page != page
            || (progress >= 0.995 && !book.finished);
        book.progress = progress;
        book.page = page;
        // Finishing is automatic, while un-finishing remains an explicit action
        // in the book menu so a finished book survives a re-read.
        if progress >= 0.995 {
            book.finished = true;
        }
        if changed {
            self.mark_library_dirty();
        }
    }

    pub(crate) fn on_reader_query_changed(&mut self, cx: &mut Context<Self>) {
        let query = self.reader_search.read(cx).text();
        if self
            .reader
            .as_ref()
            .is_some_and(|reader| reader.query == query)
        {
            return;
        }
        if let Some(reader) = self.reader.as_mut() {
            reader.query = query;
        }
        self.refresh_search_hits(cx);
    }

    pub(crate) fn toggle_search_regex(&mut self, cx: &mut Context<Self>) {
        if let Some(reader) = self.reader.as_mut() {
            reader.search_regex = !reader.search_regex;
        }
        self.refresh_search_hits(cx);
        cx.notify();
    }

    pub(crate) fn toggle_search_case(&mut self, cx: &mut Context<Self>) {
        if let Some(reader) = self.reader.as_mut() {
            reader.search_case_sensitive = !reader.search_case_sensitive;
        }
        self.refresh_search_hits(cx);
        cx.notify();
    }

    pub(crate) fn ensure_pdf_search_text(&mut self, cx: &mut Context<Self>) {
        let Some((book_id, page_count, path, pdf_session)) =
            self.reader.as_ref().and_then(|reader| {
                let crate::doc::Content::Fixed(fixed) = &reader.doc.content else {
                    return None;
                };
                if fixed.kind != crate::doc::FixedKind::Pdf
                    || fixed.page_count == 0
                    || !reader.doc.search_text.is_empty()
                    || reader.search_text_loading
                {
                    return None;
                }
                let path = fixed.source.clone().or_else(|| {
                    self.book_by_id(reader.book_id)
                        .map(|book| book.path.clone())
                })?;
                Some((
                    reader.book_id,
                    fixed.page_count,
                    path,
                    fixed.pdf_session.clone(),
                ))
            })
        else {
            return;
        };

        if let Some(reader) = self.reader.as_mut() {
            reader.search_text_loading = true;
        }
        let task = cx.background_spawn(async move {
            let pages = crate::doc::pdf::extract_text_pages_with_session(
                &path,
                page_count,
                pdf_session.as_ref(),
            );
            trim_allocator_heap();
            pages
        });
        cx.spawn(async move |this, cx| {
            let pages = task.await;
            this.update(cx, |app, cx| {
                let Some(reader) = app.reader.as_mut() else {
                    drop(pages);
                    trim_allocator_heap();
                    return;
                };
                if reader.book_id != book_id {
                    drop(pages);
                    trim_allocator_heap();
                    return;
                }
                reader.doc.search_text = pages;
                reader.search_text_loading = false;
                app.refresh_search_hits(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn refresh_search_hits(&mut self, cx: &mut Context<Self>) {
        let query = self.reader_search.read(cx).text();
        let needs_pdf_text = {
            let Some(reader) = self.reader.as_mut() else {
                return;
            };
            reader.query = query.clone();
            let options = crate::search::SearchOptions {
                regex: reader.search_regex,
                case_sensitive: reader.search_case_sensitive,
            };
            match crate::search::SearchMatcher::compile(&query, options) {
                Ok(Some(matcher)) => {
                    reader.search_error = None;
                    let needs = matches!(
                        &reader.doc.content,
                        crate::doc::Content::Fixed(f)
                            if f.kind == crate::doc::FixedKind::Pdf
                                && f.page_count > 0
                                && reader.doc.search_text.is_empty()
                    );
                    reader.hits = if needs {
                        Vec::new()
                    } else {
                        crate::search::search_document_with(&reader.doc, &matcher)
                    };
                    reader.search_matcher = Some(matcher);
                    needs
                }
                Ok(None) => {
                    reader.search_error = None;
                    reader.search_matcher = None;
                    reader.hits.clear();
                    false
                }
                Err(err) => {
                    reader.search_error = Some(err);
                    reader.search_matcher = None;
                    reader.hits.clear();
                    false
                }
            }
        };
        if needs_pdf_text {
            self.ensure_pdf_search_text(cx);
        }
    }

    pub(crate) fn is_presentation(&self) -> bool {
        self.screen == Screen::Reader && self.reader.as_ref().is_some_and(|r| r.presentation)
    }

    pub(crate) fn is_continuous(&self) -> bool {
        self.library.settings.continuous && !self.is_presentation()
    }

    pub(crate) fn effective_spread_mode(&self, reader: &ReaderState) -> SpreadMode {
        if reader.presentation {
            SpreadMode::Single
        } else {
            reader.spread
        }
    }

    pub(crate) fn set_spread_mode(&mut self, mode: SpreadMode, cx: &mut Context<Self>) {
        let Some(book_id) = self.reader.as_ref().map(|reader| reader.book_id) else {
            return;
        };
        if self
            .reader
            .as_ref()
            .is_some_and(|reader| reader.spread == mode)
            && self
                .book_by_id(book_id)
                .is_some_and(|book| book.spread == mode)
        {
            return;
        }
        if let Some(index) = self.book_index(book_id)
            && self.library.books[index].spread != mode
        {
            self.library.books[index].spread = mode;
            self.mark_library_dirty();
        }
        let continuous = self.is_continuous();
        let mut fixed_open = false;
        if let Some(reader) = self.reader.as_mut()
            && matches!(reader.doc.content, crate::doc::Content::Fixed(_))
        {
            fixed_open = true;
            reader.spread = mode;
            reader.page_cache.set_two_page(mode.two_page());
            reader.last_page_key = None;
            reader.last_secondary_page_key = None;
            reader.failed_page_keys.clear();
            reader.image_error = None;
            reader.wheel_accum = 0.0;
            reader.page_selection = None;
            reader.page_selecting = false;
            reader.page_drag_start = None;
            reader.page_dragged = false;
            reader.flow_selection = FlowSelection::default();
            reader.pending_flow_link = None;
            reader.pending_continuous_page = None;
            reader.presentation_exiting_fullscreen = false;
            reader.continuous_layout = None;
            if !continuous {
                reader.page_scroll.set_offset(point(px(0.), px(0.)));
            }
        }
        if fixed_open {
            self.ensure_page_image(cx);
            self.ensure_page_words(cx);
            self.ensure_page_links(cx);
            if !continuous {
                self.schedule_center_page(cx);
            }
        }
        self.schedule_save(cx);
        cx.notify();
    }

    pub(crate) fn enter_presentation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.screen != Screen::Reader {
            return;
        }
        let is_fixed = self
            .reader
            .as_ref()
            .is_some_and(|r| matches!(r.doc.content, crate::doc::Content::Fixed(_)));
        if !is_fixed {
            return;
        }
        self.settings_open = false;
        self.book_menu = None;
        self.reader_panel = ReaderPanel::None;
        self.reader_panel_display = ReaderPanel::None;
        self.reader_panel_anim.reset_closed();
        self.toast = None;

        let already_fullscreen = window.is_fullscreen();
        let Some(reader) = self.reader.as_mut() else {
            return;
        };
        if !reader.presentation {
            reader.presentation = true;
            reader.presentation_exiting_fullscreen = false;
            reader.pending_continuous_page = None;
            reader.continuous_layout = None;
            reader.presentation_restore_zoom = Some(reader.zoom);
            reader.zoom = 1.0;
            reader.panel = ReaderPanel::None;
            reader.wheel_accum = 0.0;
            reader.image_error = None;
            reader.page_selection = None;
            reader.page_selecting = false;
            reader.page_drag_start = None;
            reader.page_dragged = false;
            reader.flow_selection = FlowSelection::default();
            reader.page_scroll.set_offset(point(px(0.), px(0.)));
            if !already_fullscreen {
                window.toggle_fullscreen();
                reader.presentation_entered_fullscreen = true;
            } else {
                reader.presentation_entered_fullscreen = false;
            }
        }
        self.focus_handle.focus(window, cx);
        self.ensure_page_image(cx);
        self.schedule_center_page(cx);
        cx.notify();
    }

    pub(crate) fn exit_presentation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(reader) = self.reader.as_mut() else {
            return;
        };
        if !reader.presentation {
            return;
        }
        reader.presentation = false;
        if let Some(prev_zoom) = reader.presentation_restore_zoom.take() {
            reader.zoom = prev_zoom.clamp(MIN_READER_ZOOM, MAX_READER_ZOOM);
        }
        let exiting_fullscreen = reader.presentation_entered_fullscreen && window.is_fullscreen();
        if exiting_fullscreen {
            window.toggle_fullscreen();
        }
        reader.presentation_entered_fullscreen = false;
        reader.presentation_exiting_fullscreen = exiting_fullscreen;
        reader.image_error = None;
        reader.wheel_accum = 0.0;
        reader.page_scroll.set_offset(point(px(0.), px(0.)));
        if self.library.settings.continuous
            && let crate::doc::Content::Fixed(fixed) = &reader.doc.content
        {
            let mode = if reader.presentation {
                SpreadMode::Single
            } else {
                reader.spread
            };
            reader.pending_continuous_page = Some(reader.page);
            reader.continuous_layout = None;
            let spread_index = spread_of_page(reader.page, mode);
            let (_, page_h) = Self::continuous_page_metrics(fixed, reader.zoom, window, mode);
            let (pad_y, gap_y) = Self::continuous_spacing(window.scale_factor());
            let offset = Self::continuous_page_scroll_y(spread_index, page_h, pad_y, gap_y);
            reader.scroll.set_offset(point(px(0.), px(offset)));
        }
        self.focus_handle.focus(window, cx);
        self.ensure_page_image(cx);
        self.ensure_page_words(cx);
        self.schedule_center_page(cx);
        cx.notify();
    }

    pub(crate) fn toggle_presentation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_presentation() {
            self.exit_presentation(window, cx);
        } else {
            self.enter_presentation(window, cx);
        }
    }

    pub(crate) fn open_panel(
        &mut self,
        panel: ReaderPanel,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.reader.is_none() {
            return;
        }
        if self.is_presentation() {
            self.exit_presentation(window, cx);
        }
        if self.reader_panel == panel {
            self.reader_panel = ReaderPanel::None;
            self.focus_handle.focus(window, cx);
        } else {
            self.reader_panel = panel;
            self.reader_panel_display = panel;
            if panel == ReaderPanel::Search {
                let handle = self.reader_search.read(cx).focus_handle();
                handle.focus(window, cx);
                self.ensure_pdf_search_text(cx);
                self.refresh_search_hits(cx);
            } else {
                self.focus_handle.focus(window, cx);
            }
        }
        if let Some(reader) = self.reader.as_mut() {
            reader.panel = self.reader_panel;
        }
        cx.notify();
    }

    pub(crate) fn close_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.reader_panel = ReaderPanel::None;
        if let Some(reader) = self.reader.as_mut() {
            reader.panel = ReaderPanel::None;
        }
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    pub(crate) fn jump_to_section(&mut self, section: usize, cx: &mut Context<Self>) {
        let Some(reader) = self.reader.as_mut() else {
            return;
        };
        let count = flow_section_count(&reader.doc);
        if count == 0 {
            return;
        }
        let section = section.min(count.saturating_sub(1));
        if reader.flow_heights_measured && section < reader.flow_section_heights.len() {
            let y: f32 = reader.flow_section_heights[..section].iter().sum();
            let max = reader.scroll.max_offset().y;
            if max > px(0.) {
                let x = reader.scroll.offset().x;
                reader.scroll.set_offset(point(x, -px(y).min(max)));
            }
        }
        reader.scroll.scroll_to_top_of_item(section);
        reader.current_section = section;
        reader.toc_hint = None;
        reader.restored = true;
        let book_id = reader.book_id;
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(45))
                .await;
            this.update(cx, |app, cx| {
                if app
                    .reader
                    .as_ref()
                    .is_some_and(|reader| reader.book_id == book_id)
                {
                    app.sync_progress();
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn jump_to_flow_anchor(&mut self, anchor: &str, cx: &mut Context<Self>) {
        let normalized =
            crate::doc::links::normalize_heading_slug(&crate::doc::links::decode_percent(anchor));
        if normalized.is_empty() {
            return;
        }
        let section = self.reader.as_ref().and_then(|reader| {
            let crate::doc::Content::Flow(flow) = &reader.doc.content else {
                return None;
            };
            flow.sections
                .iter()
                .enumerate()
                .find_map(|(index, section)| {
                    let title = section.title.as_ref()?;
                    (crate::doc::links::normalize_heading_slug(title) == normalized)
                        .then_some(index)
                })
        });
        if let Some(section) = section {
            self.jump_to_section(section, cx);
        }
    }

    pub(crate) fn activate_link(
        &mut self,
        href: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let href = href.trim();
        if href.is_empty() {
            return;
        }
        if let Some(fragment) = href.strip_prefix('#') {
            let mut flow_anchor = None;
            let mut sheet_jump = None;
            if let Some(reader) = self.reader.as_ref() {
                match &reader.doc.content {
                    crate::doc::Content::Flow(_) => flow_anchor = Some(fragment.to_string()),
                    crate::doc::Content::Sheets(sheets) => {
                        sheet_jump = find_sheet_for_location(sheets, fragment);
                    }
                    crate::doc::Content::Fixed(_) => {}
                }
            }
            if let Some(anchor) = flow_anchor {
                self.jump_to_flow_anchor(&anchor, cx);
            }
            if let Some(sheet) = sheet_jump {
                self.jump_to_sheet(sheet, cx);
            }
            return;
        }
        if has_uri_scheme(href) {
            cx.open_url(href);
            return;
        }
        let base = self.reader.as_ref().and_then(|reader| {
            self.book_by_id(reader.book_id)
                .and_then(|book| book.path.parent().map(Path::to_path_buf))
        });
        if let Some(base) = base {
            let without_suffix = href.split(['#', '?']).next().unwrap_or(href);
            let decoded = crate::doc::links::decode_percent(without_suffix);
            let candidate = PathBuf::from(decoded);
            let resolved = if candidate.is_absolute() {
                candidate
            } else {
                base.join(candidate)
            };
            let resolved = std::fs::canonicalize(&resolved).unwrap_or(resolved);
            if resolved.is_file()
                && (Format::from_path(&resolved) != Format::Unknown || looks_like_text(&resolved))
            {
                self.open_paths(vec![resolved], window, cx);
                return;
            }
        }
        self.toast(
            tr("Не удалось открыть ссылку", "Could not open link"),
            true,
            cx,
        );
    }

    pub(crate) fn activate_link_target(
        &mut self,
        target: &crate::doc::LinkTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match target {
            crate::doc::LinkTarget::Url(url) => {
                self.clear_text_selection(cx);
                self.activate_link(url, window, cx);
            }
            crate::doc::LinkTarget::Page(page) => {
                self.clear_text_selection(cx);
                self.jump_to_page(*page, cx);
            }
        }
    }

    pub(crate) fn jump_to_page(&mut self, page: usize, cx: &mut Context<Self>) {
        let Some(reader) = self.reader.as_mut() else {
            return;
        };
        let count = fixed_page_count(&reader.doc);
        if count == 0 {
            return;
        }
        let continuous = self.library.settings.continuous && !reader.presentation;
        let mode = if reader.presentation {
            SpreadMode::Single
        } else {
            reader.spread
        };
        let page = page.min(count.saturating_sub(1));
        reader.page = page;
        if continuous {
            reader.pending_continuous_page = Some(page);
            reader.presentation_exiting_fullscreen = false;
            let max = reader.scroll.max_offset().y;
            if max > px(0.) {
                let rows = spread_count(count, mode).max(1);
                let spread = spread_of_page(page, mode);
                reader
                    .scroll
                    .set_offset(point(px(0.), -max * spread as f32 / rows as f32));
            }
        }
        reader.image_error = None;
        reader.failed_page_keys.clear();
        reader.toc_hint = None;
        reader.page_selection = None;
        reader.page_selecting = false;
        reader.page_drag_start = None;
        reader.page_dragged = false;
        reader.flow_selection = FlowSelection::default();
        reader.pending_flow_link = None;
        self.ensure_page_image(cx);
        self.ensure_page_words(cx);
        self.sync_progress();
        self.schedule_center_page(cx);
        cx.notify();
    }

    fn reader_input_blocked(&self) -> bool {
        self.settings_open || self.reader_panel != ReaderPanel::None || self.book_menu.is_some()
    }

    pub(crate) fn begin_reader_pan(
        &mut self,
        position: Point<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        if self.reader_input_blocked() {
            return;
        }
        let fixed_continuous = self.is_continuous()
            && self
                .reader
                .as_ref()
                .is_some_and(|reader| matches!(reader.doc.content, crate::doc::Content::Fixed(_)));
        let Some(reader) = self.reader.as_mut() else {
            return;
        };
        let origin = match &reader.doc.content {
            crate::doc::Content::Flow(_) => reader.scroll.offset(),
            crate::doc::Content::Fixed(_) => {
                if fixed_continuous {
                    reader.scroll.offset()
                } else {
                    reader.page_scroll.offset()
                }
            }
            crate::doc::Content::Sheets(_) => reader.sheet_scroll.offset(),
        };
        reader.pan = Some(ReaderPan {
            start: position,
            origin,
            source_x: reader.source_scroll_x,
        });
        cx.notify();
    }

    pub(crate) fn update_reader_pan(
        &mut self,
        position: Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.reader_input_blocked() {
            if let Some(reader) = self.reader.as_mut() {
                reader.pan = None;
            }
            cx.notify();
            return;
        }
        let fixed_continuous = self.is_continuous()
            && self
                .reader
                .as_ref()
                .is_some_and(|reader| matches!(reader.doc.content, crate::doc::Content::Fixed(_)));
        let fixed_single = self
            .reader
            .as_ref()
            .is_some_and(|reader| matches!(reader.doc.content, crate::doc::Content::Fixed(_)))
            && !fixed_continuous;
        let mut source_new_x = None;
        let mut source_new_y = 0.0_f32;
        {
            let Some(reader) = self.reader.as_mut() else {
                return;
            };
            let Some(pan) = reader.pan else {
                return;
            };
            let dx = (position.x - pan.start.x).as_f32();
            let dy = (position.y - pan.start.y).as_f32();
            match &reader.doc.content {
                crate::doc::Content::Flow(_) => {
                    if reader.doc.format == Format::Source {
                        let max_x = source_scroll_max_x(reader).unwrap_or(0.0);
                        source_new_x = Some((pan.source_x - dx).clamp(0.0, max_x));
                        let max_y = reader.scroll.max_offset().y.as_f32().max(0.0);
                        source_new_y = (pan.origin.y.as_f32() + dy).clamp(-max_y, 0.0);
                    } else {
                        let max = reader.scroll.max_offset();
                        let x = (pan.origin.x.as_f32() + dx).clamp(-max.x.as_f32().max(0.0), 0.0);
                        let y = (pan.origin.y.as_f32() + dy).clamp(-max.y.as_f32().max(0.0), 0.0);
                        reader.scroll.set_offset(point(gpui::px(x), gpui::px(y)));
                    }
                }
                crate::doc::Content::Fixed(_) => {
                    if fixed_continuous {
                        let max = reader.scroll.max_offset();
                        let x = (pan.origin.x.as_f32() + dx).clamp(-max.x.as_f32().max(0.0), 0.0);
                        let y = (pan.origin.y.as_f32() + dy).clamp(-max.y.as_f32().max(0.0), 0.0);
                        reader.scroll.set_offset(point(gpui::px(x), gpui::px(y)));
                    } else {
                        let max = reader.page_scroll.max_offset();
                        let x = (pan.origin.x.as_f32() + dx).clamp(-max.x.as_f32().max(0.0), 0.0);
                        let y = (pan.origin.y.as_f32() + dy).clamp(-max.y.as_f32().max(0.0), 0.0);
                        reader
                            .page_scroll
                            .set_offset(point(gpui::px(x), gpui::px(y)));
                    }
                }
                crate::doc::Content::Sheets(_) => {
                    let max = reader.sheet_scroll.max_offset();
                    let x = (pan.origin.x.as_f32() + dx).clamp(-max.x.as_f32().max(0.0), 0.0);
                    let y = (pan.origin.y.as_f32() + dy).clamp(-max.y.as_f32().max(0.0), 0.0);
                    reader
                        .sheet_scroll
                        .set_offset(point(gpui::px(x), gpui::px(y)));
                }
            }
        }
        if let Some(new_x) = source_new_x {
            self.set_source_scroll_x(new_x);
            if let Some(reader) = self.reader.as_mut() {
                let x = reader.scroll.offset().x;
                reader.scroll.set_offset(point(x, gpui::px(source_new_y)));
            }
        }
        if fixed_continuous {
            self.sync_continuous_page(window, cx);
        } else if fixed_single {
            self.ensure_page_image(cx);
        }
        cx.notify();
    }

    pub(crate) fn finish_reader_pan(&mut self, cx: &mut Context<Self>) {
        let had = if let Some(reader) = self.reader.as_mut() {
            reader.pan.take().is_some()
        } else {
            false
        };
        if had {
            self.sync_progress();
            cx.notify();
        }
    }

    pub(crate) fn ensure_page_words(&mut self, cx: &mut Context<Self>) {
        self.ensure_page_words_for(None, cx);
    }

    pub(crate) fn ensure_page_words_for_page(&mut self, page: usize, cx: &mut Context<Self>) {
        self.ensure_page_words_for(Some(page), cx);
    }

    fn ensure_page_words_for(&mut self, extra_page: Option<usize>, cx: &mut Context<Self>) {
        let Some(reader) = self.reader.as_ref() else {
            return;
        };
        let fixed = match &reader.doc.content {
            crate::doc::Content::Fixed(fixed) => fixed.clone(),
            _ => return,
        };
        if fixed.kind == crate::doc::FixedKind::Slides || fixed.page_count == 0 {
            return;
        }
        let Some(book) = self.book_by_id(reader.book_id) else {
            return;
        };
        let book_id = reader.book_id;
        let current = reader.page.min(fixed.page_count.saturating_sub(1));
        let book_path = book.path.clone();
        let mode = self.effective_spread_mode(reader);
        let targets = fixed_target_pages(
            current,
            fixed.page_count,
            mode,
            self.is_continuous(),
            extra_page,
        );

        let mut to_load = Vec::new();
        if let Some(reader) = self.reader.as_mut() {
            for page in targets {
                if !reader.page_words_cache.contains_key(&page)
                    && reader.page_words_loading.insert(page)
                {
                    to_load.push(page);
                }
            }
        }
        if to_load.is_empty() {
            return;
        }

        for page in to_load {
            let book_path = book_path.clone();
            let fixed = fixed.clone();
            let task = cx.background_spawn(async move {
                crate::doc::load_page_words(&book_path, &fixed, page)
            });
            cx.spawn(async move |this, cx| {
                let result = task.await;
                this.update(cx, |app, cx| {
                    if let Some(reader) = app.reader.as_mut()
                        && reader.book_id == book_id
                    {
                        reader.page_words_loading.remove(&page);
                        reader
                            .page_words_cache
                            .insert(page, result.unwrap_or_default());
                        crate::telemetry::set_word_cache_pages(reader.page_words_cache.len());
                        const MAX_CACHED_WORD_PAGES: usize = 12;
                        let mode = if reader.presentation {
                            SpreadMode::Single
                        } else {
                            reader.spread
                        };
                        let count = fixed_page_count(&reader.doc);
                        let current = reader.page.min(count.saturating_sub(1));
                        let (left, right) =
                            spread_pages(spread_of_page(current, mode), count, mode);
                        while reader.page_words_cache.len() > MAX_CACHED_WORD_PAGES {
                            let keep_range = reader.page_selection.map(ordered_page_points);
                            let evict = reader
                                .page_words_cache
                                .keys()
                                .copied()
                                .filter(|&p| {
                                    p != current
                                        && Some(p) != left
                                        && Some(p) != right
                                        && !keep_range.is_some_and(|(start, end)| {
                                            p >= start.page && p <= end.page
                                        })
                                })
                                .max_by_key(|&p| p.abs_diff(current));
                            if let Some(evict) = evict {
                                reader.page_words_cache.remove(&evict);
                                crate::telemetry::set_word_cache_pages(
                                    reader.page_words_cache.len(),
                                );
                            } else {
                                break;
                            }
                        }
                    } else {
                        drop(result);
                        trim_allocator_heap();
                    }
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
    }

    pub(crate) fn ensure_page_links(&mut self, cx: &mut Context<Self>) {
        self.ensure_page_links_for(None, cx);
    }

    fn ensure_page_links_for(&mut self, extra_page: Option<usize>, cx: &mut Context<Self>) {
        let Some(reader) = self.reader.as_ref() else {
            return;
        };
        let fixed = match &reader.doc.content {
            crate::doc::Content::Fixed(fixed) => fixed.clone(),
            _ => return,
        };
        if fixed.kind == crate::doc::FixedKind::Slides || fixed.page_count == 0 {
            return;
        }
        let Some(book) = self.book_by_id(reader.book_id) else {
            return;
        };
        let book_id = reader.book_id;
        let current = reader.page.min(fixed.page_count.saturating_sub(1));
        let book_path = book.path.clone();
        let mode = self.effective_spread_mode(reader);
        let targets = fixed_target_pages(
            current,
            fixed.page_count,
            mode,
            self.is_continuous(),
            extra_page,
        );

        let mut to_load = Vec::new();
        if let Some(reader) = self.reader.as_mut() {
            for page in targets {
                if !reader.page_links_cache.contains_key(&page)
                    && reader.page_links_loading.insert(page)
                {
                    to_load.push(page);
                }
            }
        }
        if to_load.is_empty() {
            return;
        }

        for page in to_load {
            let book_path = book_path.clone();
            let fixed = fixed.clone();
            let task = cx.background_spawn(async move {
                crate::doc::load_page_links(&book_path, &fixed, page)
            });
            cx.spawn(async move |this, cx| {
                let result = task.await;
                this.update(cx, |app, cx| {
                    if let Some(reader) = app.reader.as_mut()
                        && reader.book_id == book_id
                    {
                        reader.page_links_loading.remove(&page);
                        reader
                            .page_links_cache
                            .insert(page, result.unwrap_or_default());
                        const MAX_CACHED_LINK_PAGES: usize = 12;
                        let mode = if reader.presentation {
                            SpreadMode::Single
                        } else {
                            reader.spread
                        };
                        let count = fixed_page_count(&reader.doc);
                        let current = reader.page.min(count.saturating_sub(1));
                        let (left, right) =
                            spread_pages(spread_of_page(current, mode), count, mode);
                        while reader.page_links_cache.len() > MAX_CACHED_LINK_PAGES {
                            let evict = reader
                                .page_links_cache
                                .keys()
                                .copied()
                                .filter(|&p| p != current && Some(p) != left && Some(p) != right)
                                .max_by_key(|&p| p.abs_diff(current));
                            if let Some(evict) = evict {
                                reader.page_links_cache.remove(&evict);
                            } else {
                                break;
                            }
                        }
                    } else {
                        drop(result);
                        trim_allocator_heap();
                    }
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
    }

    pub(crate) fn page_word_at(
        words: &[crate::doc::PageWord],
        position: Point<gpui::Pixels>,
        bounds: gpui::Bounds<gpui::Pixels>,
        allow_far: bool,
    ) -> Option<usize> {
        if bounds.size.width <= gpui::px(0.)
            || bounds.size.height <= gpui::px(0.)
            || words.is_empty()
        {
            return None;
        }
        let raw_x = (position.x - bounds.left()).as_f32() / bounds.size.width.as_f32();
        let raw_y = (position.y - bounds.top()).as_f32() / bounds.size.height.as_f32();
        if !allow_far && (!(0.0..=1.0).contains(&raw_x) || !(0.0..=1.0).contains(&raw_y)) {
            return None;
        }
        let x = raw_x.clamp(0.0, 1.0);
        let y = raw_y.clamp(0.0, 1.0);
        if let Some(exact) = words.iter().position(|word| {
            x >= word.rect.x
                && x <= word.rect.x + word.rect.w
                && y >= word.rect.y
                && y <= word.rect.y + word.rect.h
        }) {
            return Some(exact);
        }
        let mut best: Option<(usize, f32)> = None;
        for (index, word) in words.iter().enumerate() {
            let cx = x.clamp(word.rect.x, word.rect.x + word.rect.w);
            let cy = y.clamp(word.rect.y, word.rect.y + word.rect.h);
            let dx = (x - cx).abs();
            let dy = (y - cy).abs();
            if !allow_far && (dx > 0.035 || dy > 0.02) {
                continue;
            }
            let score = dy * 4.0 + dx;
            if best.is_none_or(|(_, best_score)| score < best_score) {
                best = Some((index, score));
            }
        }
        best.map(|(index, _)| index)
    }

    pub(crate) fn begin_page_selection(
        &mut self,
        page: usize,
        position: Point<gpui::Pixels>,
        bounds: gpui::Bounds<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        if self.reader_input_blocked() {
            return;
        }
        let missing_words = self
            .reader
            .as_ref()
            .is_some_and(|reader| !reader.page_words_cache.contains_key(&page));
        if missing_words {
            self.ensure_page_words_for_page(page, cx);
        }
        let Some(reader) = self.reader.as_mut() else {
            return;
        };
        reader.flow_selection = FlowSelection::default();
        reader.pending_flow_link = None;
        reader.sheet_selection = None;
        let Some(words) = reader.page_words_cache.get(&page) else {
            reader.page_selection = None;
            reader.page_selecting = false;
            reader.page_drag_start = None;
            reader.page_dragged = false;
            cx.notify();
            return;
        };
        if let Some(word) = Self::page_word_at(words, position, bounds, false) {
            let anchor = PagePoint { page, word };
            reader.page_selection = Some(PageSelection {
                anchor,
                focus: anchor,
            });
            reader.page_selecting = true;
            reader.page_drag_start = Some(position);
            reader.page_dragged = false;
        } else {
            reader.page_selection = None;
            reader.page_selecting = false;
            reader.page_drag_start = None;
            reader.page_dragged = false;
        }
        cx.notify();
    }

    pub(crate) fn update_page_selection(
        &mut self,
        page: usize,
        position: Point<gpui::Pixels>,
        bounds: gpui::Bounds<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) {
        if self.reader_input_blocked() {
            return;
        }
        let missing_words = self.reader.as_ref().is_some_and(|reader| {
            reader.page_selecting
                && reader.page_selection.is_some()
                && !reader.page_words_cache.contains_key(&page)
        });
        if missing_words {
            self.ensure_page_words_for_page(page, cx);
            return;
        }
        let Some(reader) = self.reader.as_mut() else {
            return;
        };
        if !reader.page_selecting {
            return;
        }
        let Some(selection) = reader.page_selection.as_mut() else {
            return;
        };
        let Some(words) = reader.page_words_cache.get(&page) else {
            return;
        };
        let moved_enough = reader.page_drag_start.is_some_and(|start| {
            (position.x - start.x).abs().as_f32() >= 4.0
                || (position.y - start.y).abs().as_f32() >= 4.0
        });
        let Some(word) = Self::page_word_at(words, position, bounds, true) else {
            return;
        };
        let focus = PagePoint { page, word };
        let was_dragged = reader.page_dragged;
        if moved_enough || focus != selection.anchor {
            reader.page_dragged = true;
        }
        if selection.focus != focus || reader.page_dragged != was_dragged {
            selection.focus = focus;
            cx.notify();
        }
    }

    pub(crate) fn copy_page_selection(&mut self, cx: &mut Context<Self>) {
        let Some(reader) = self.reader.as_ref() else {
            return;
        };
        let Some(selection) = reader.page_selection else {
            return;
        };
        let (start, end) = ordered_page_points(selection);
        let all_cached = (start.page..=end.page).all(|p| reader.page_words_cache.contains_key(&p));
        if all_cached {
            let out = format_page_selection_text(&reader.page_words_cache, start, end);
            if !out.trim().is_empty() {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(out));
            }
            return;
        }
        let fixed = match &reader.doc.content {
            crate::doc::Content::Fixed(fixed) => fixed.clone(),
            _ => return,
        };
        let Some(book) = self.book_by_id(reader.book_id) else {
            return;
        };
        let book_path = book.path.clone();
        let mut cached = BTreeMap::new();
        for page in start.page..=end.page {
            if let Some(words) = reader.page_words_cache.get(&page) {
                cached.insert(page, words.clone());
            }
        }
        let task = cx.background_spawn(async move {
            let mut pages = cached;
            for page in start.page..=end.page {
                pages.entry(page).or_insert_with(|| {
                    crate::doc::load_page_words(&book_path, &fixed, page).unwrap_or_default()
                });
            }
            format_page_selection_text(&pages, start, end)
        });
        cx.spawn(async move |_, cx| {
            let out = task.await;
            if !out.trim().is_empty() {
                cx.update(|cx| {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(out));
                });
            }
        })
        .detach();
    }

    pub(crate) fn select_all_page(&mut self, cx: &mut Context<Self>) {
        if self.is_presentation() {
            return;
        }
        if self.is_continuous() {
            self.ensure_page_words(cx);
            let Some(reader) = self.reader.as_mut() else {
                return;
            };
            let page_count = fixed_page_count(&reader.doc);
            if page_count == 0 {
                return;
            }
            reader.page_selection = Some(PageSelection {
                anchor: PagePoint { page: 0, word: 0 },
                focus: PagePoint {
                    page: page_count - 1,
                    word: usize::MAX,
                },
            });
            reader.page_selecting = false;
            reader.page_drag_start = None;
            reader.page_dragged = true;
            reader.flow_selection = FlowSelection::default();
            reader.pending_flow_link = None;
            reader.sheet_selection = None;
            cx.notify();
            return;
        }
        let Some((mode, page, count)) = self.reader.as_ref().map(|reader| {
            (
                self.effective_spread_mode(reader),
                reader.page,
                fixed_page_count(&reader.doc),
            )
        }) else {
            return;
        };
        if count == 0 {
            return;
        }
        let (left, right) = spread_pages(spread_of_page(page.min(count - 1), mode), count, mode);
        let pages: Vec<usize> = left.into_iter().chain(right).collect();
        let missing = self.reader.as_ref().is_some_and(|reader| {
            pages
                .iter()
                .any(|page| !reader.page_words_cache.contains_key(page))
        });
        if missing {
            self.ensure_page_words(cx);
            return;
        }
        let Some(reader) = self.reader.as_mut() else {
            return;
        };
        let mut anchor = None;
        let mut focus = None;
        for page in pages {
            let Some(words) = reader.page_words_cache.get(&page) else {
                continue;
            };
            if words.is_empty() {
                continue;
            }
            if anchor.is_none() {
                anchor = Some(PagePoint { page, word: 0 });
            }
            focus = Some(PagePoint {
                page,
                word: words.len() - 1,
            });
        }
        if let (Some(anchor), Some(focus)) = (anchor, focus) {
            reader.page_selection = Some(PageSelection { anchor, focus });
            reader.page_selecting = false;
            reader.page_drag_start = None;
            reader.page_dragged = true;
            reader.flow_selection = FlowSelection::default();
            reader.pending_flow_link = None;
            reader.sheet_selection = None;
            cx.notify();
        }
    }

    pub(crate) fn begin_flow_selection(
        &mut self,
        key: FlowKey,
        offset: usize,
        cx: &mut Context<Self>,
    ) {
        if self.reader_input_blocked() {
            return;
        }
        let Some(reader) = self.reader.as_mut() else {
            return;
        };
        let Some(text_len) = flow_block_len(&reader.doc.content, key) else {
            return;
        };
        let offset = offset.min(text_len);
        let point = FlowPoint { key, offset };
        let link = flow_link_at(&reader.doc.content, key, offset);
        reader.page_selection = None;
        reader.page_selecting = false;
        reader.page_drag_start = None;
        reader.page_dragged = false;
        reader.sheet_selection = None;
        reader.flow_selection = FlowSelection {
            anchor: Some(point),
            focus: Some(point),
            dragging: true,
        };
        reader.pending_flow_link = link;
        cx.notify();
    }

    pub(crate) fn extend_flow_selection(
        &mut self,
        key: FlowKey,
        offset: usize,
        cx: &mut Context<Self>,
    ) {
        if self.reader_input_blocked() {
            return;
        }
        let Some(reader) = self.reader.as_mut() else {
            return;
        };
        let Some(text_len) = flow_block_len(&reader.doc.content, key) else {
            return;
        };
        reader.pending_flow_link = None;
        if !reader.flow_selection.dragging {
            return;
        }
        let point = FlowPoint {
            key,
            offset: offset.min(text_len),
        };
        if reader.flow_selection.focus != Some(point) {
            reader.flow_selection.focus = Some(point);
            cx.notify();
        }
    }

    pub(crate) fn copy_flow_selection(&mut self, cx: &mut Context<Self>) {
        let Some(reader) = self.reader.as_ref() else {
            return;
        };
        let Some((start, end)) = ordered_flow_points(&reader.flow_selection) else {
            return;
        };
        let out = copy_flow_range_text(&reader.doc.content, start, end);
        if !out.is_empty() {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(out));
        }
    }

    pub(crate) fn select_all_flow(&mut self, cx: &mut Context<Self>) {
        let continuous = self.is_continuous();
        let Some(reader) = self.reader.as_mut() else {
            return;
        };
        if reader.presentation {
            return;
        }
        let is_slides = matches!(
            reader.doc.content,
            crate::doc::Content::Fixed(ref fixed) if fixed.kind == crate::doc::FixedKind::Slides
        );
        let section_only = (is_slides && !continuous).then_some(reader.page);
        let Some((first_key, last_key, last_len)) =
            flow_selection_bounds(&reader.doc.content, section_only)
        else {
            return;
        };
        let start = FlowPoint {
            key: first_key,
            offset: 0,
        };
        let end = FlowPoint {
            key: last_key,
            offset: last_len,
        };
        reader.page_selection = None;
        reader.page_selecting = false;
        reader.page_drag_start = None;
        reader.page_dragged = false;
        reader.sheet_selection = None;
        reader.pending_flow_link = None;
        reader.flow_selection = FlowSelection {
            anchor: Some(start),
            focus: Some(end),
            dragging: false,
        };
        cx.notify();
    }

    pub(crate) fn clear_text_selection(&mut self, cx: &mut Context<Self>) {
        if !self.has_text_selection() {
            return;
        }
        let Some(reader) = self.reader.as_mut() else {
            return;
        };
        reader.page_selection = None;
        reader.page_selecting = false;
        reader.page_drag_start = None;
        reader.page_dragged = false;
        reader.flow_selection = FlowSelection::default();
        reader.pending_flow_link = None;
        reader.sheet_selection = None;
        cx.notify();
    }

    pub(crate) fn finish_all_selections(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut changed = false;
        let mut open_link = None;
        if let Some(reader) = self.reader.as_mut() {
            if reader.page_selecting {
                reader.page_selecting = false;
                reader.page_drag_start = None;
                if !reader.page_dragged {
                    reader.page_selection = None;
                }
                changed = true;
            }
            if reader.flow_selection.dragging {
                reader.flow_selection.dragging = false;
                let click = reader.flow_selection.anchor.is_some()
                    && reader.flow_selection.anchor == reader.flow_selection.focus;
                if click {
                    open_link = reader.pending_flow_link.take();
                    reader.flow_selection = FlowSelection::default();
                } else {
                    reader.pending_flow_link = None;
                }
                changed = true;
            }
            if let Some(selection) = reader.sheet_selection.as_mut()
                && selection.dragging
            {
                selection.dragging = false;
                changed = true;
            }
        }
        if changed {
            cx.notify();
        }
        if let Some(href) = open_link {
            self.activate_link(&href, window, cx);
        }
    }

    pub(crate) fn has_text_selection(&self) -> bool {
        self.reader.as_ref().is_some_and(|reader| {
            reader.page_selection.is_some()
                || reader.flow_selection.anchor.is_some()
                || reader.flow_selection.focus.is_some()
                || reader.sheet_selection.is_some()
        })
    }

    pub(crate) fn begin_sheet_selection(&mut self, row: usize, col: usize, cx: &mut Context<Self>) {
        if self.reader_input_blocked() {
            return;
        }
        let Some(reader) = self.reader.as_mut() else {
            return;
        };
        let cell = SheetCellPos { row, col };
        reader.sheet_selection = Some(SheetSelection {
            anchor: cell,
            focus: cell,
            dragging: true,
        });
        reader.page_selection = None;
        reader.page_selecting = false;
        reader.page_drag_start = None;
        reader.page_dragged = false;
        reader.flow_selection = FlowSelection::default();
        reader.pending_flow_link = None;
        cx.notify();
    }

    pub(crate) fn update_sheet_selection(
        &mut self,
        row: usize,
        col: usize,
        cx: &mut Context<Self>,
    ) {
        if self.reader_input_blocked() {
            return;
        }
        let Some(reader) = self.reader.as_mut() else {
            return;
        };
        if let Some(selection) = reader.sheet_selection.as_mut()
            && selection.dragging
            && selection.focus != (SheetCellPos { row, col })
        {
            selection.focus = SheetCellPos { row, col };
            cx.notify();
        }
    }

    pub(crate) fn finish_sheet_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let link = self.reader.as_ref().and_then(|reader| {
            let selection = reader.sheet_selection?;
            if !selection.dragging || selection.anchor != selection.focus {
                return None;
            }
            let crate::doc::Content::Sheets(sheets) = &reader.doc.content else {
                return None;
            };
            let sheet = sheets.sheets.get(reader.sheet_index)?;
            let cell = sheet
                .rows
                .get(selection.anchor.row)?
                .get(selection.anchor.col)?;
            cell.link.clone()
        });
        let mut changed = false;
        if let Some(reader) = self.reader.as_mut()
            && let Some(selection) = reader.sheet_selection.as_mut()
            && selection.dragging
        {
            selection.dragging = false;
            changed = true;
        }
        if changed {
            cx.notify();
        }
        if let Some(link) = link {
            self.activate_link(&link, window, cx);
        }
    }

    pub(crate) fn select_all_sheet(&mut self, cx: &mut Context<Self>) {
        let Some(reader) = self.reader.as_mut() else {
            return;
        };
        let crate::doc::Content::Sheets(sheets) = &reader.doc.content else {
            return;
        };
        let Some(sheet) = sheets.sheets.get(reader.sheet_index) else {
            return;
        };
        let rows = sheet.rows.len().saturating_sub(1);
        let cols = sheet
            .rows
            .iter()
            .map(Vec::len)
            .max()
            .unwrap_or(1)
            .saturating_sub(1);
        reader.page_selection = None;
        reader.page_selecting = false;
        reader.page_drag_start = None;
        reader.page_dragged = false;
        reader.flow_selection = FlowSelection::default();
        reader.pending_flow_link = None;
        reader.sheet_selection = Some(SheetSelection {
            anchor: SheetCellPos { row: 0, col: 0 },
            focus: SheetCellPos {
                row: rows,
                col: cols,
            },
            dragging: false,
        });
        cx.notify();
    }

    pub(crate) fn copy_sheet_selection(&mut self, cx: &mut Context<Self>) {
        let Some(reader) = self.reader.as_ref() else {
            return;
        };
        let Some(selection) = reader.sheet_selection else {
            return;
        };
        let crate::doc::Content::Sheets(sheets) = &reader.doc.content else {
            return;
        };
        let Some(sheet) = sheets.sheets.get(reader.sheet_index) else {
            return;
        };
        let row_start = selection.anchor.row.min(selection.focus.row);
        let row_end = selection.anchor.row.max(selection.focus.row);
        let col_start = selection.anchor.col.min(selection.focus.col);
        let col_end = selection.anchor.col.max(selection.focus.col);
        let mut out = String::new();
        for row in row_start..=row_end {
            for col in col_start..=col_end {
                if col > col_start {
                    out.push('\t');
                }
                if let Some(cell) = sheet.rows.get(row).and_then(|row| row.get(col)) {
                    out.push_str(&cell.text);
                }
            }
            out.push('\n');
        }
        if !out.is_empty() {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(out));
        }
    }

    pub(crate) fn center_page_scroll(&mut self, cx: &mut Context<Self>) {
        let Some(reader) = self.reader.as_ref() else {
            return;
        };
        let max = reader.page_scroll.max_offset();
        if max.x > px(0.) || max.y > px(0.) {
            reader
                .page_scroll
                .set_offset(point(-max.x / 2.0, -max.y / 2.0));
            cx.notify();
        }
    }

    pub(crate) fn schedule_center_page(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self
            .reader
            .as_ref()
            .map(|reader| (reader.book_id, reader.page))
        else {
            return;
        };
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(45))
                .await;
            this.update(cx, |app, cx| {
                if app
                    .reader
                    .as_ref()
                    .is_some_and(|reader| (reader.book_id, reader.page) == target)
                {
                    app.center_page_scroll(cx);
                }
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn jump_to_sheet(&mut self, sheet: usize, cx: &mut Context<Self>) {
        let Some(reader) = self.reader.as_mut() else {
            return;
        };
        let crate::doc::Content::Sheets(sheets) = &reader.doc.content else {
            return;
        };
        reader.sheet_index = sheet.min(sheets.sheets.len().saturating_sub(1));
        reader.toc_hint = None;
        reader.sheet_selection = None;
        reader.pending_flow_link = None;
        reader.sheet_scroll.set_offset(point(px(0.), px(0.)));
        cx.notify();
    }

    pub(crate) fn toggle_toc_node(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(reader) = self.reader.as_mut() else {
            return;
        };
        if !reader.toc_collapsed.remove(&index) {
            reader.toc_collapsed.insert(index);
        }
        cx.notify();
    }

    pub(crate) fn expand_all_toc(&mut self, cx: &mut Context<Self>) {
        let Some(reader) = self.reader.as_mut() else {
            return;
        };
        reader.toc_collapsed.clear();
        cx.notify();
    }

    pub(crate) fn collapse_all_toc(&mut self, cx: &mut Context<Self>) {
        let Some(reader) = self.reader.as_mut() else {
            return;
        };
        let meta = compute_toc_meta(&reader.doc.toc);
        reader.toc_collapsed = meta
            .iter()
            .enumerate()
            .filter_map(|(index, entry)| entry.has_children.then_some(index))
            .collect();
        cx.notify();
    }

    pub(crate) fn jump_from_toc(
        &mut self,
        toc_index: usize,
        target: usize,
        cx: &mut Context<Self>,
    ) {
        let kind = self
            .reader
            .as_ref()
            .map(|reader| match &reader.doc.content {
                crate::doc::Content::Flow(_) => 0,
                crate::doc::Content::Fixed(_) => 1,
                crate::doc::Content::Sheets(_) => 2,
            });
        match kind {
            Some(0) => self.jump_to_section(target, cx),
            Some(1) => self.jump_to_page(target, cx),
            Some(2) => self.jump_to_sheet(target, cx),
            _ => return,
        }
        if let Some(reader) = self.reader.as_mut() {
            reader.toc_hint = Some(toc_index);
        }
        cx.notify();
    }

    pub(crate) fn jump_to_hit(&mut self, location: SearchLocation, cx: &mut Context<Self>) {
        match location {
            SearchLocation::Section(section) => self.jump_to_section(section, cx),
            SearchLocation::Page(page) => self.jump_to_page(page, cx),
            SearchLocation::Sheet(sheet) => self.jump_to_sheet(sheet, cx),
        }
    }

    pub(crate) fn add_bookmark(&mut self, cx: &mut Context<Self>) {
        self.sync_progress();
        let Some(reader) = self.reader.as_ref() else {
            return;
        };
        let mode = self.effective_spread_mode(reader);
        let (progress, page) = compute_progress(reader, mode);
        let (label, section) = bookmark_label(reader);
        let Some(index) = self.book_index(reader.book_id) else {
            return;
        };
        if self.library.books[index]
            .bookmarks
            .iter()
            .any(|bookmark| bookmark.section == section && bookmark.page == page)
        {
            self.toast(
                tr("Закладка здесь уже есть", "A bookmark already exists here"),
                false,
                cx,
            );
            return;
        }
        let id = (now_ts() as u64) ^ ((page as u64) << 32) ^ (section as u64);
        self.library.books[index]
            .bookmarks
            .push(crate::model::Bookmark {
                id,
                label: label.clone(),
                section,
                page,
                fraction: progress,
                created_at: now_ts(),
            });
        self.schedule_save(cx);
        let message = match self.lang() {
            Language::Ru => format!("Закладка «{label}» добавлена"),
            Language::En => format!("Bookmark “{label}” added"),
        };
        self.toast(message, false, cx);
    }

    pub(crate) fn remove_bookmark(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(reader) = self.reader.as_ref() else {
            return;
        };
        let Some(index) = self.book_index(reader.book_id) else {
            return;
        };
        self.library.books[index]
            .bookmarks
            .retain(|bookmark| bookmark.id != id);
        self.schedule_save(cx);
        cx.notify();
    }

    pub(crate) fn jump_to_bookmark(&mut self, id: u64, cx: &mut Context<Self>) {
        let Some(reader) = self.reader.as_ref() else {
            return;
        };
        let Some(index) = self.book_index(reader.book_id) else {
            return;
        };
        let Some(bookmark) = self.library.books[index]
            .bookmarks
            .iter()
            .find(|bookmark| bookmark.id == id)
            .cloned()
        else {
            return;
        };
        let fixed = matches!(reader.doc.content, crate::doc::Content::Fixed(_));
        let sheets = matches!(reader.doc.content, crate::doc::Content::Sheets(_));
        if fixed {
            self.jump_to_page(bookmark.page, cx);
        } else if sheets {
            self.jump_to_sheet(bookmark.section, cx);
        } else {
            self.jump_to_section(bookmark.section, cx);
            if let Some(reader) = self.reader.as_mut() {
                let max = reader.scroll.max_offset().y;
                if max > px(0.) {
                    let x = reader.scroll.offset().x;
                    let y = -max * bookmark.fraction.clamp(0.0, 1.0);
                    reader.scroll.set_offset(point(x, y));
                }
            }
        }
    }

    pub(crate) fn on_external_drop(
        &mut self,
        paths: &gpui::ExternalPaths,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dropped = paths.paths().to_vec();
        let task = cx.background_spawn(async move {
            let mut dropped_dirs = Vec::new();
            let files: Vec<PathBuf> = dropped
                .iter()
                .flat_map(|path| {
                    if path.is_dir() {
                        dropped_dirs.push(path.clone());
                        scan_folder(path, 4000)
                    } else {
                        vec![path.clone()]
                    }
                })
                .filter(|path| Format::from_path(path) != Format::Unknown || looks_like_text(path))
                .collect();
            (files, dropped_dirs)
        });
        cx.spawn(async move |this, cx| {
            let (files, dropped_dirs) = task.await;
            this.update(cx, |app, cx| {
                if files.is_empty() {
                    app.toast(
                        tr(
                            "Среди перетащенных файлов нет поддерживаемых книг",
                            "No supported books were dropped",
                        ),
                        true,
                        cx,
                    );
                    return;
                }
                app.import_paths_with_folders(files, &dropped_dirs, true, cx);
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn import_paths(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        self.import_paths_with_folders(paths, &[], true, cx);
    }

    fn import_paths_with_folders(
        &mut self,
        paths: Vec<PathBuf>,
        folders: &[PathBuf],
        reset_nav: bool,
        cx: &mut Context<Self>,
    ) {
        let mut added_folder = false;
        for folder in folders {
            if crate::model::add_folder_root(&mut self.library.folders, folder) {
                added_folder = true;
            }
        }
        if paths.is_empty() {
            if added_folder {
                self.folder_counts_cache = None;
                self.schedule_save(cx);
                cx.notify();
            }
            return;
        }
        let prev_len = self.library.books.len();
        let report = import_paths(&mut self.library.books, &paths);
        if report.added > 0 || added_folder {
            if report.added > 0 {
                self.mark_library_dirty();
                let mut queued = Vec::new();
                for book in &self.library.books[prev_len..] {
                    if matches!(book.format, Format::Pdf | Format::Djvu)
                        && book.cover.is_none()
                        && self.cover_queued.insert(book.id)
                    {
                        queued.push(book.id);
                    }
                }
                for id in queued {
                    self.cover_queue.push_back(id);
                }
                self.start_next_cover(cx);
                self.enrich_metadata(cx);
            } else {
                self.folder_counts_cache = None;
            }
            self.schedule_save(cx);
        }
        self.reset_library_scroll();
        let lang = self.lang();
        let message = if report.added == 0 && added_folder && folders.len() == 1 {
            let name = folder_display_name(&folders[0]);
            match lang {
                Language::Ru => format!("Каталог «{name}» добавлен (книг: {})", report.duplicates),
                Language::En => format!("Folder “{name}” added ({} books)", report.duplicates),
            }
        } else {
            let mut message = if report.added == 1 {
                lang.pick("Добавлена 1 книга", "Added 1 book").to_string()
            } else {
                match lang {
                    Language::Ru => format!("Добавлено книг: {}", report.added),
                    Language::En => format!("Added {} books", report.added),
                }
            };
            if report.duplicates > 0 {
                match lang {
                    Language::Ru => {
                        message.push_str(&format!(" · уже в библиотеке: {}", report.duplicates))
                    }
                    Language::En => {
                        message.push_str(&format!(" · already in library: {}", report.duplicates))
                    }
                }
            }
            if report.skipped > 0 {
                match lang {
                    Language::Ru => message.push_str(&format!(" · пропущено: {}", report.skipped)),
                    Language::En => message.push_str(&format!(" · skipped: {}", report.skipped)),
                }
            }
            message
        };
        self.toast(message, report.added == 0 && !added_folder, cx);
        if reset_nav {
            self.nav = NavSection::All;
            self.folder_root = None;
            self.folder_current = None;
            self.format_filter = None;
            self.author_filter = None;
        }
        cx.notify();
    }

    pub(crate) fn open_paths(
        &mut self,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut dirs = Vec::new();
        let mut files = Vec::new();
        for path in paths {
            if path.is_dir() {
                dirs.push(path.clone());
                files.extend(scan_folder(&path, 5000));
            } else if path.is_file() {
                files.push(path);
            }
        }
        if files.is_empty() {
            return;
        }
        let requested: Vec<PathBuf> = files
            .iter()
            .map(|path| std::fs::canonicalize(path).unwrap_or_else(|_| path.clone()))
            .collect();
        self.import_paths_with_folders(files, &dirs, true, cx);
        let target = self
            .library
            .books
            .iter()
            .find(|book| requested.iter().any(|path| path == &book.path))
            .map(|book| book.id);
        if let Some(id) = target {
            self.open_book(id, window, cx);
        }
    }

    pub(crate) fn pick_files(&mut self, cx: &mut Context<Self>) {
        if self.import.busy {
            return;
        }
        self.import.busy = true;
        self.toast(
            tr(
                "Выберите книги в диалоге…",
                "Choose books in the file dialog…",
            ),
            false,
            cx,
        );
        let lang = self.lang();
        let task = cx.background_spawn(async move {
            rfd::FileDialog::new()
                .set_title(lang.pick("Добавить книги в Iris", "Add books to Iris"))
                .add_filter(
                    lang.pick("Книги и документы", "Books and documents"),
                    &[
                        "pdf", "djvu", "djv", "md", "markdown", "docx", "pptx", "xlsx", "txt",
                        "text", "rs", "py", "js", "ts", "tsx", "jsx", "c", "h", "cpp", "hpp", "cs",
                        "java", "kt", "go", "rb", "php", "swift", "lua", "sh", "bash", "sql",
                        "html", "css", "json", "yaml", "yml", "toml", "xml", "ini", "conf", "tex",
                        "log",
                    ],
                )
                .add_filter(lang.pick("Все файлы", "All files"), &["*"])
                .pick_files()
        });
        cx.spawn(async move |this, cx| {
            let files = task.await.unwrap_or_default();
            this.update(cx, |app, cx| {
                app.import.busy = false;
                if files.is_empty() {
                    app.toast("", false, cx);
                } else {
                    app.import_paths(files, cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn pick_folder(&mut self, cx: &mut Context<Self>) {
        if self.import.busy {
            return;
        }
        self.import.busy = true;
        self.toast(
            tr("Выберите папку для добавления…", "Choose a folder to add…"),
            false,
            cx,
        );
        let lang = self.lang();
        let task = cx.background_spawn(async move {
            let folder = rfd::FileDialog::new()
                .set_title(lang.pick("Добавить папку с книгами", "Add a folder with books"))
                .pick_folder();
            folder.map(|folder| (folder.clone(), scan_folder(&folder, 5000)))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |app, cx| {
                app.import.busy = false;
                match result {
                    Some((folder, files)) if !files.is_empty() => {
                        app.import_paths_with_folders(files, &[folder], true, cx);
                    }
                    Some((_folder, _)) => {
                        app.toast(
                            tr(
                                "В папке не найдено поддерживаемых книг",
                                "No supported books were found in that folder",
                            ),
                            true,
                            cx,
                        );
                    }
                    None => {
                        app.toast("", false, cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn rescan_folder(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
        if self.import.busy {
            return;
        }
        self.import.busy = true;
        let name = folder_display_name(&folder);
        let message = match self.lang() {
            Language::Ru => format!("Обновляю каталог «{name}»…"),
            Language::En => format!("Rescanning folder “{name}”…"),
        };
        self.toast(message, false, cx);
        let existing_paths: Vec<(u64, PathBuf)> = self
            .library
            .books
            .iter()
            .filter(|book| book.path.starts_with(&folder))
            .map(|book| (book.id, book.path.clone()))
            .collect();
        let scan_root = folder.clone();
        let task = cx.background_spawn(async move {
            let files = scan_folder(&scan_root, 5000);
            let missing_updates: Vec<(u64, bool)> = existing_paths
                .into_iter()
                .map(|(id, path)| (id, !path.exists()))
                .collect();
            (files, missing_updates)
        });
        cx.spawn(async move |this, cx| {
            let (files, missing_updates) = task.await;
            this.update(cx, |app, cx| {
                app.import.busy = false;
                let mut changed = false;
                for (id, missing) in missing_updates {
                    if let Some(ix) = app.book_index(id)
                        && app.library.books[ix].missing != missing
                    {
                        app.library.books[ix].missing = missing;
                        changed = true;
                    }
                }
                if changed {
                    app.mark_library_dirty();
                    app.schedule_save(cx);
                }
                if files.is_empty() {
                    app.toast(
                        tr(
                            "В каталоге нет поддерживаемых книг",
                            "No supported books found in this folder",
                        ),
                        false,
                        cx,
                    );
                    cx.notify();
                } else {
                    app.import_paths_with_folders(files, &[folder], false, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Flushes evicted/cleared `RenderImage`s from the GPU texture atlas via `window.drop_image`.
    pub(crate) fn flush_gpu_image_drops(&mut self, window: &mut Window) {
        let Some(reader) = self.reader.as_mut() else {
            return;
        };
        if reader.page_cache.pending_gpu_drops.is_empty() {
            return;
        }
        for image in reader.page_cache.pending_gpu_drops.drain(..) {
            let _ = window.drop_image(image);
        }
        reader.page_cache.sync_telemetry();
    }

    pub(crate) fn clear_reader_gpu_cache(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(reader) = self.reader.as_mut() {
            reader.page_cache.clear_all();
            reader.last_page_key = None;
            reader.last_secondary_page_key = None;
            reader.failed_page_keys.clear();
        }
        self.flush_gpu_image_drops(window);
        self.reader_image_cache.update(cx, |cache, cx| {
            cache.clear(window, cx);
        });
        self.page_queue.clear();
        self.page_jobs.clear();
        self.pdf_scheduler.clear();
        trim_allocator_heap();
    }

    fn document_cache_paths(&self, reader: &ReaderState) -> Vec<PathBuf> {
        let mut paths = Vec::new();
        if let Some(book) = self.book_by_id(reader.book_id) {
            paths.push(book.path.clone());
        }
        if let crate::doc::Content::Fixed(fixed) = &reader.doc.content
            && let Some(source) = &fixed.source
            && !paths.iter().any(|existing| existing == source)
        {
            paths.push(source.clone());
        }
        paths
    }

    pub(crate) fn clear_document_disk_cache_at(root: &Path, paths: &[PathBuf]) {
        for path in paths {
            let id_hex = format!("{:016x}", crate::model::stable_id(path));
            for bucket in ["pages", "media"] {
                let dir = root.join("cache").join(bucket).join(&id_hex);
                if dir.exists() {
                    let _ = std::fs::remove_dir_all(&dir);
                }
            }
        }
    }

    fn queue_closed_document_disk_cleanup(&mut self, book_id: u64, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        if let Some((_, existing)) = self
            .pending_disk_cache_cleanups
            .iter_mut()
            .find(|(id, _)| *id == book_id)
        {
            for path in paths {
                if !existing.iter().any(|item| item == &path) {
                    existing.push(path);
                }
            }
        } else {
            self.pending_disk_cache_cleanups.push((book_id, paths));
        }
    }

    fn flush_pending_disk_cache_cleanups(&mut self, cx: &mut Context<Self>) {
        if self.page_workers > 0 || self.pending_disk_cache_cleanups.is_empty() {
            return;
        }
        let active_id = self.reader.as_ref().map(|reader| reader.book_id);
        let loading_id = self.loading_book;
        let mut to_remove = Vec::new();
        let mut retained = Vec::new();
        for (book_id, paths) in self.pending_disk_cache_cleanups.drain(..) {
            if active_id == Some(book_id) || loading_id == Some(book_id) {
                retained.push((book_id, paths));
            } else {
                to_remove.push(paths);
            }
        }
        self.pending_disk_cache_cleanups = retained;
        if to_remove.is_empty() {
            return;
        }
        cx.background_spawn(async move {
            let root = crate::model::data_root();
            for paths in to_remove {
                Self::clear_document_disk_cache_at(&root, &paths);
            }
        })
        .detach();
    }

    fn release_closed_document(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(reader) = self.reader.as_mut() {
            if reader.presentation_entered_fullscreen && window.is_fullscreen() {
                window.toggle_fullscreen();
            }
            reader.presentation = false;
            reader.presentation_entered_fullscreen = false;
        }
        self.sync_progress();
        let closed = self
            .reader
            .as_ref()
            .map(|reader| (reader.book_id, self.document_cache_paths(reader)));
        self.clear_reader_gpu_cache(window, cx);
        self.reader = None;
        self.reader_panel = ReaderPanel::None;
        self.reader_panel_display = ReaderPanel::None;
        self.reader_panel_anim.reset_closed();
        self.reader_search
            .update(cx, |field, cx| field.clear(window, cx));
        if let Some((book_id, paths)) = closed {
            self.queue_closed_document_disk_cleanup(book_id, paths);
        }
        trim_allocator_heap();
    }

    pub(crate) fn set_source_scroll_x(&mut self, next_x: f32) {
        let Some(reader) = self.reader.as_mut() else {
            return;
        };
        let clamped = match source_scroll_max_x(reader) {
            Some(max_x) if max_x > 0.5 => next_x.clamp(0.0, max_x),
            Some(_) => 0.0,
            None => next_x.max(0.0),
        };
        reader.source_scroll_x = clamped;
        for handle in reader.code_scrolls.values() {
            let y = handle.offset().y;
            if handle.bounds().size.width.as_f32() > 1.0 {
                let limit = handle.max_offset().x.as_f32().max(0.0);
                handle.set_offset(point(gpui::px(-(clamped.min(limit))), y));
            } else {
                handle.set_offset(point(gpui::px(-clamped), y));
            }
        }
    }

    pub(crate) fn sync_source_code_scrolls(&mut self) {
        let Some(reader) = self.reader.as_mut() else {
            return;
        };
        if reader.doc.format != Format::Source {
            return;
        }
        let crate::doc::Content::Flow(flow) = &reader.doc.content else {
            return;
        };
        let virtualize = flow.sections.len() > FLOW_VIRTUALIZE_THRESHOLD
            && reader.flow_heights_measured
            && reader.flow_section_heights.len() == flow.sections.len();
        let (vis_start, vis_end) = if virtualize {
            let scroll_y = (-reader.scroll.offset().y.as_f32()).max(0.0);
            let viewport_h = reader.viewport_size.height.as_f32().max(280.0);
            flow_visible_window(&reader.flow_section_heights, scroll_y, viewport_h)
        } else {
            (0, flow.sections.len().saturating_sub(1))
        };
        let mut any_laid_out = false;
        let mut visible_max_x = 0.0_f32;
        for (&(si, _), handle) in &reader.code_scrolls {
            if si >= vis_start && si <= vis_end && handle.bounds().size.width.as_f32() > 1.0 {
                any_laid_out = true;
                visible_max_x = visible_max_x.max(handle.max_offset().x.as_f32().max(0.0));
            }
        }
        if !any_laid_out {
            return;
        }
        reader.source_scroll_x = reader.source_scroll_x.clamp(0.0, visible_max_x);
        let target_x = reader.source_scroll_x;
        for handle in reader.code_scrolls.values() {
            let y = handle.offset().y;
            if handle.bounds().size.width.as_f32() > 1.0 {
                let limit = handle.max_offset().x.as_f32().max(0.0);
                let desired = -(target_x.min(limit));
                if (handle.offset().x.as_f32() - desired).abs() > 0.25 {
                    handle.set_offset(point(gpui::px(desired), y));
                }
            } else {
                let desired = -target_x;
                if (handle.offset().x.as_f32() - desired).abs() > 0.25 {
                    handle.set_offset(point(gpui::px(desired), y));
                }
            }
        }
    }

    pub(crate) fn sync_flow_section_heights(&mut self, viewport_width: f32) {
        let Some((format, zoom)) = self
            .reader
            .as_ref()
            .map(|reader| (reader.doc.format, reader.zoom))
        else {
            return;
        };
        let layout_key = flow_layout_key(&self.library.settings, format, zoom, viewport_width);
        let Some(reader) = self.reader.as_mut() else {
            return;
        };
        let crate::doc::Content::Flow(flow) = &reader.doc.content else {
            return;
        };
        let count = flow.sections.len();
        if count <= FLOW_VIRTUALIZE_THRESHOLD {
            reader.flow_layout_key = Some(layout_key);
            reader.flow_section_heights.clear();
            reader.flow_heights_measured = false;
            return;
        }
        if reader.flow_layout_key != Some(layout_key) || reader.flow_section_heights.len() != count
        {
            reader.flow_layout_key = Some(layout_key);
            reader.flow_section_heights.clear();
            reader.flow_section_heights.resize(count, 0.0);
            reader.flow_heights_measured = false;
            return;
        }
        if !reader.flow_heights_measured {
            let mut all_valid = true;
            for (idx, h_slot) in reader.flow_section_heights.iter_mut().enumerate() {
                if let Some(bounds) = reader.scroll.bounds_for_item(idx) {
                    let h = bounds.size.height.as_f32();
                    if h > 0.0 {
                        *h_slot = h;
                    } else {
                        all_valid = false;
                    }
                } else {
                    all_valid = false;
                }
            }
            if all_valid {
                reader.flow_heights_measured = true;
            }
        }
    }

    #[inline]
    pub(crate) fn snap_to_device_pixel(value: f32, scale_factor: f32) -> f32 {
        let scale = scale_factor.clamp(1.0, 4.0);
        (value * scale).round() / scale
    }

    /// Chooses a frame size `>= min_content` so `(frame - display)` is an even number of
    /// device pixels, placing centered pages on exact integer device pixels without
    /// spawning phantom 1px scrollbars when fitting inside `viewport_dim`.
    pub(crate) fn snap_centered_frame_dim(
        viewport_dim: f32,
        min_content: f32,
        display: f32,
        scale_factor: f32,
    ) -> f32 {
        let scale = scale_factor.clamp(1.0, 4.0);
        let disp_px = (display * scale).round() as i32;
        let min_content_px = (min_content * scale).ceil() as i32;
        let viewport_px = (viewport_dim * scale).floor() as i32;
        let frame_px = if viewport_px >= min_content_px {
            let mut px = viewport_px;
            if (px - disp_px) % 2 != 0 {
                if px > min_content_px {
                    px -= 1;
                } else {
                    px += 1;
                }
            }
            px
        } else {
            let mut px = min_content_px;
            if (px - disp_px) % 2 != 0 {
                px += 1;
            }
            px
        };
        frame_px as f32 / scale
    }

    pub(crate) fn continuous_spacing(scale_factor: f32) -> (f32, f32) {
        (
            Self::snap_to_device_pixel(18.0, scale_factor),
            Self::snap_to_device_pixel(16.0, scale_factor),
        )
    }

    pub(crate) fn page_layout(
        fixed: &crate::doc::FixedDoc,
        zoom: f32,
        scale_factor: f32,
        viewport: gpui::Size<gpui::Pixels>,
        presentation: bool,
        mode: SpreadMode,
    ) -> (f32, f32, f32, f32) {
        let zoom = zoom.clamp(MIN_READER_ZOOM, MAX_READER_ZOOM);
        let scale_factor = scale_factor.clamp(1.0, 4.0);
        let ui_scale = crate::ui::metrics::scale();
        let avail_w = if presentation {
            viewport.width.as_f32().max(320.0)
        } else {
            (viewport.width.as_f32() - 36.0).max(320.0)
        };
        let avail_h = if presentation {
            viewport.height.as_f32().max(280.0)
        } else {
            (viewport.height.as_f32() - 110.0 * ui_scale - 36.0).max(280.0)
        };
        let aspect = fixed.aspect.max(0.1);
        let fit_w = if mode.two_page() {
            ((avail_w - SPREAD_GAP) * 0.5)
                .max(120.0)
                .min(avail_h / aspect)
        } else {
            avail_w.min(avail_h / aspect)
        };
        let raw_w = (fit_w * zoom).max(120.0);
        let phys_w = (raw_w * scale_factor)
            .round()
            .max((120.0 * scale_factor).round());
        let phys_h = (phys_w * aspect).round().max(1.0);
        let display_w = phys_w / scale_factor;
        let display_h = phys_h / scale_factor;
        (avail_w, avail_h, display_w, display_h)
    }

    pub(crate) fn slide_page_layout(
        zoom: f32,
        _scale_factor: f32,
        viewport: gpui::Size<gpui::Pixels>,
        presentation: bool,
        mode: SpreadMode,
    ) -> (f32, f32, f32, f32) {
        let zoom = zoom.clamp(MIN_READER_ZOOM, MAX_READER_ZOOM);
        let ui_scale = crate::ui::metrics::scale();
        let avail_w = if presentation {
            viewport.width.as_f32().max(320.0)
        } else {
            (viewport.width.as_f32() - 80.0).max(320.0)
        };
        let avail_h = if presentation {
            viewport.height.as_f32().max(260.0)
        } else {
            (viewport.height.as_f32() - 110.0 * ui_scale - 40.0).max(260.0)
        };
        let max_w = if mode.two_page() {
            ((avail_w - SPREAD_GAP) * 0.5).max(120.0)
        } else {
            avail_w
        };
        let fit_w = max_w.min(avail_h * 16.0 / 9.0);
        let min_w = if mode.two_page() { 120.0 } else { 160.0 };
        let slide_w = (fit_w * zoom).max(min_w);
        let slide_h = slide_w * 9.0 / 16.0;
        (avail_w, avail_h, slide_w, slide_h)
    }

    pub(crate) fn page_spread_frame_size(
        fixed: &crate::doc::FixedDoc,
        zoom: f32,
        scale_factor: f32,
        viewport: gpui::Size<gpui::Pixels>,
        presentation: bool,
        mode: SpreadMode,
    ) -> (f32, f32, f32, f32) {
        let scale_factor = scale_factor.clamp(1.0, 4.0);
        let ui_scale = crate::ui::metrics::scale();
        let scroll_w = viewport.width.as_f32().max(320.0);
        let scroll_h = if presentation {
            viewport.height.as_f32().max(280.0)
        } else {
            (viewport.height.as_f32() - 110.0 * ui_scale).max(280.0)
        };
        let pad = if presentation { 0.0 } else { 36.0 };
        let (_, _, display_w, display_h) =
            Self::page_layout(fixed, zoom, scale_factor, viewport, presentation, mode);
        let spread_w = spread_width(display_w, mode);
        let frame_w =
            Self::snap_centered_frame_dim(scroll_w, spread_w + pad, spread_w, scale_factor);
        let frame_h =
            Self::snap_centered_frame_dim(scroll_h, display_h + pad, display_h, scale_factor);
        (scroll_w, scroll_h, frame_w, frame_h)
    }

    pub(crate) fn slide_page_frame_size(
        zoom: f32,
        scale_factor: f32,
        viewport: gpui::Size<gpui::Pixels>,
        presentation: bool,
        mode: SpreadMode,
    ) -> (f32, f32, f32, f32) {
        let (avail_w, avail_h, slide_w, slide_h) =
            Self::slide_page_layout(zoom, scale_factor, viewport, presentation, mode);
        let pad = if presentation { 0.0 } else { 36.0 };
        let spread_w = spread_width(slide_w, mode);
        (
            avail_w,
            avail_h,
            avail_w.max(spread_w + pad),
            avail_h.max(slide_h + pad),
        )
    }

    /// Computes exact `(width_px, height_px)` to rasterize for the current display size.
    /// In the 50%..200% range (`phys_w <= 1600`, `2x <= 4096`), returns exact `2x` integer
    /// supersampled dimensions so GPUI's linear atlas sampler performs an exact 2x2 box
    /// downsample without aspect drift or low-DPI stroke blur.
    pub(crate) fn page_render_dimensions(
        fixed: &crate::doc::FixedDoc,
        zoom: f32,
        scale_factor: f32,
        viewport: gpui::Size<gpui::Pixels>,
        continuous: bool,
        presentation: bool,
        mode: SpreadMode,
    ) -> (u32, u32) {
        let zoom = zoom.clamp(MIN_READER_ZOOM, MAX_READER_ZOOM);
        let scale_factor = scale_factor.clamp(1.0, 4.0);
        let (_, _, display_w, display_h) =
            Self::page_layout(fixed, zoom, scale_factor, viewport, presentation, mode);
        let phys_w = (display_w * scale_factor).round().max(1.0) as u32;
        let phys_h = (display_h * scale_factor).round().max(1.0) as u32;
        let aspect = fixed.aspect.max(0.1);
        let gpu_safe_max_w = (6144.0 / aspect.max(1.0)).floor().max(320.0) as u32;
        // Two-page spreads render at exact physical resolution so both visible
        // pages load quickly and fit in the spread-aware L1 cache instead of
        // lingering as L2 thumbnails.
        let use_2x = !mode.two_page()
            && scale_factor < 1.5
            && phys_w <= SUPERSAMPLE_2X_MAX_PHYS_W
            && phys_w.saturating_mul(2) <= SUPERSAMPLE_2X_MAX_DIM
            && phys_h.saturating_mul(2) <= SUPERSAMPLE_2X_MAX_DIM;
        let ss = if use_2x { 2 } else { 1 };
        let target_w = phys_w.saturating_mul(ss);
        let target_h = phys_h.saturating_mul(ss);

        match fixed.kind {
            crate::doc::FixedKind::Pdf => {
                if !continuous && fixed.pdf_session.is_some() {
                    let w = target_w.clamp(120, 16384);
                    let h = if w == target_w {
                        target_h.clamp(120, (16384.0 * aspect).round().max(120.0) as u32)
                    } else {
                        ((w as f32) * aspect).round().max(1.0) as u32
                    };
                    (w, h)
                } else {
                    let w = target_w.clamp(120, gpu_safe_max_w.min(4096));
                    let h = if w == target_w {
                        target_h.min(4096)
                    } else {
                        ((w as f32) * aspect).round().max(1.0) as u32
                    };
                    (w, h)
                }
            }
            crate::doc::FixedKind::Djvu => {
                let max_w = crate::doc::djvu::MAX_RENDER_WIDTH.min(gpu_safe_max_w);
                let w = target_w.clamp(crate::doc::djvu::MIN_RENDER_WIDTH, max_w);
                let h = if w == target_w {
                    target_h.min(6144)
                } else {
                    ((w as f32) * aspect).round().max(1.0) as u32
                };
                (w, h)
            }
            crate::doc::FixedKind::Slides => (0, 0),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn compute_clip_rect(
        fixed: &crate::doc::FixedDoc,
        zoom: f32,
        scale_factor: f32,
        viewport: gpui::Size<gpui::Pixels>,
        scroll_offset: Point<gpui::Pixels>,
        width_px: u32,
        height_px: u32,
        continuous: bool,
        presentation: bool,
        mode: SpreadMode,
        page: usize,
        page_count: usize,
    ) -> Option<PageClip> {
        if continuous || fixed.kind != crate::doc::FixedKind::Pdf || fixed.pdf_session.is_none() {
            return None;
        }
        let full_w = width_px.max(1) as i32;
        let full_h = height_px.max(1) as i32;
        if full_w <= CLIP_THRESHOLD_PX && full_h <= CLIP_THRESHOLD_PX {
            return None;
        }
        let (_, _, display_w, display_h) =
            Self::page_layout(fixed, zoom, scale_factor, viewport, presentation, mode);
        let (scroll_w, scroll_h, frame_w, frame_h) =
            Self::page_spread_frame_size(fixed, zoom, scale_factor, viewport, presentation, mode);
        let spread_w = spread_width(display_w, mode);
        let mut page_left_in_frame = ((frame_w - spread_w) * 0.5).max(0.0);
        if mode.two_page() {
            let spread = spread_of_page(page.min(page_count.saturating_sub(1)), mode);
            let (left, _) = spread_pages(spread, page_count, mode);
            if left != Some(page) {
                page_left_in_frame += display_w + SPREAD_GAP;
            }
        }
        let page_top_in_frame = ((frame_h - display_h) * 0.5).max(0.0);
        let scroll_x = (-scroll_offset.x.as_f32()).max(0.0);
        let scroll_y = (-scroll_offset.y.as_f32()).max(0.0);
        let vis_x0 = (scroll_x - page_left_in_frame).clamp(0.0, display_w);
        let vis_y0 = (scroll_y - page_top_in_frame).clamp(0.0, display_h);
        let vis_x1 = (scroll_x + scroll_w - page_left_in_frame).clamp(0.0, display_w);
        let vis_y1 = (scroll_y + scroll_h - page_top_in_frame).clamp(0.0, display_h);
        let px_scale_x = full_w as f32 / display_w.max(1.0);
        let px_scale_y = full_h as f32 / display_h.max(1.0);
        let _ = scale_factor;
        let pad = 256;
        let left = (((vis_x0 * px_scale_x) as i32 - pad).max(0) / 128) * 128;
        let top = (((vis_y0 * px_scale_y) as i32 - pad).max(0) / 128) * 128;
        let right = ((((vis_x1 * px_scale_x).ceil() as i32 + pad + 127) / 128) * 128)
            .min(full_w)
            .max(left + 1);
        let bottom = ((((vis_y1 * px_scale_y).ceil() as i32 + pad + 127) / 128) * 128)
            .min(full_h)
            .max(top + 1);
        if right - left >= full_w && bottom - top >= full_h {
            return None;
        }
        Some(PageClip {
            left,
            top,
            right,
            bottom,
            full_w,
            full_h,
        })
    }

    pub(crate) fn page_key_for(
        &self,
        reader: &ReaderState,
        page: usize,
        allow_clip: bool,
    ) -> Option<PageKey> {
        let crate::doc::Content::Fixed(fixed) = &reader.doc.content else {
            return None;
        };
        if fixed.kind == crate::doc::FixedKind::Slides {
            return None;
        }
        let continuous = self.library.settings.continuous && !reader.presentation;
        let mode = self.effective_spread_mode(reader);
        let (width_px, height_px) = Self::page_render_dimensions(
            fixed,
            reader.zoom,
            reader.scale_factor,
            reader.viewport_size,
            continuous,
            reader.presentation,
            mode,
        );
        let clip = if allow_clip {
            Self::compute_clip_rect(
                fixed,
                reader.zoom,
                reader.scale_factor,
                reader.viewport_size,
                reader.page_scroll.offset(),
                width_px,
                height_px,
                continuous,
                reader.presentation,
                mode,
                page,
                fixed.page_count,
            )
        } else {
            None
        };
        Some(PageKey {
            page,
            width_px,
            height_px,
            clip,
        })
    }

    fn make_page_job(
        &self,
        reader: &ReaderState,
        generation: u64,
        key: PageKey,
        is_thumb: bool,
    ) -> Option<PageJob> {
        let crate::doc::Content::Fixed(fixed) = &reader.doc.content else {
            return None;
        };
        if fixed.kind == crate::doc::FixedKind::Slides {
            return None;
        }
        let book = self.book_by_id(reader.book_id)?;
        let path = fixed.source.clone().unwrap_or_else(|| book.path.clone());
        let mode = self.effective_spread_mode(reader);
        let (_, _, display_w, _) = Self::page_layout(
            fixed,
            reader.zoom,
            reader.scale_factor,
            reader.viewport_size,
            reader.presentation,
            mode,
        );
        let phys_w = (display_w * reader.scale_factor).round().max(1.0) as u32;
        let lcd_text = !is_thumb && key.width_px == phys_w && reader.scale_factor.fract() == 0.0;
        Some(PageJob {
            book_id: reader.book_id,
            generation,
            key,
            is_thumb,
            lcd_text,
            kind: fixed.kind,
            path,
            session: fixed.pdf_session.clone(),
        })
    }

    fn enqueue_page_job(&mut self, job: PageJob, front: bool) {
        let job_key = (job.book_id, job.key);
        if self.page_jobs.contains(&job_key) {
            return;
        }
        if let Some(reader) = self.reader.as_ref()
            && reader.book_id == job.book_id
        {
            if job.is_thumb && reader.page_cache.l2_thumbs.contains(&job.key.page) {
                return;
            }
            if !job.is_thumb && reader.page_cache.l1.contains(&job.key) {
                return;
            }
        }
        self.page_jobs.insert(job_key);
        if front {
            self.page_queue.push_front(job);
        } else {
            self.page_queue.push_back(job);
        }
    }

    pub(crate) fn ensure_page_image(&mut self, cx: &mut Context<Self>) {
        let Some((book_id, current_page, count, is_slides, mode, aspect)) =
            self.reader.as_ref().map(|r| {
                let is_slides = fixed_kind(&r.doc) == Some(crate::doc::FixedKind::Slides);
                let aspect = match &r.doc.content {
                    crate::doc::Content::Fixed(fixed) => fixed.aspect.max(0.1),
                    _ => 1.414,
                };
                (
                    r.book_id,
                    r.page,
                    fixed_page_count(&r.doc),
                    is_slides,
                    self.effective_spread_mode(r),
                    aspect,
                )
            })
        else {
            return;
        };
        if is_slides || count == 0 {
            return;
        }
        if let Some(reader) = self.reader.as_mut() {
            reader.page_cache.set_two_page(mode.two_page());
        }
        let uses_pdfium = self.reader.as_ref().is_some_and(|r| {
            matches!(
                &r.doc.content,
                crate::doc::Content::Fixed(fixed)
                    if fixed.kind == crate::doc::FixedKind::Pdf && fixed.pdf_session.is_some()
            )
        });
        if uses_pdfium {
            self.update_pdf_viewport(cx);
            return;
        }
        let is_djvu = self
            .reader
            .as_ref()
            .is_some_and(|r| fixed_kind(&r.doc) == Some(crate::doc::FixedKind::Djvu));
        let continuous = self.is_continuous();
        let current = current_page.min(count.saturating_sub(1));
        let spread = spread_of_page(current, mode);
        let (left, right) = spread_pages(spread, count, mode);
        let visible_pages: Vec<usize> = left.into_iter().chain(right).collect();
        let visible_keys: Vec<(usize, PageKey)> = self
            .reader
            .as_ref()
            .map(|r| {
                visible_pages
                    .iter()
                    .filter_map(|&page| self.page_key_for(r, page, true).map(|key| (page, key)))
                    .collect()
            })
            .unwrap_or_default();
        let Some(current_key) = visible_keys
            .iter()
            .find(|(page, _)| *page == current)
            .or_else(|| visible_keys.first())
            .map(|(_, key)| *key)
        else {
            return;
        };
        let secondary_key = visible_keys
            .iter()
            .find(|(page, _)| *page != current)
            .map(|(_, key)| *key);
        let thumb_h = ((L2_THUMB_WIDTH_PX as f32) * aspect).round().max(1.0) as u32;

        let (changed, generation) = {
            let Some(reader) = self.reader.as_mut() else {
                return;
            };
            let changed = reader.last_page_key != Some(current_key)
                || reader.last_secondary_page_key != secondary_key;
            if !changed && reader.image_error.is_some() {
                return;
            }
            reader.active_page.store(current, Ordering::Relaxed);
            // Touch L1/L2 MRU if present
            for (page, key) in &visible_keys {
                let _ = reader.page_cache.l1.get(key);
                let _ = reader.page_cache.l2_thumbs.get(page);
            }
            if changed {
                reader.last_page_key = Some(current_key);
                reader.last_secondary_page_key = secondary_key;
                reader.failed_page_keys.clear();
                reader.image_error = None;
                (
                    true,
                    reader.nav_generation.fetch_add(1, Ordering::Relaxed) + 1,
                )
            } else {
                (false, reader.nav_generation.load(Ordering::Relaxed))
            }
        };

        if changed {
            let row_count = spread_count(count, mode);
            let min_keep = spread_first_page(spread.saturating_sub(1), count, mode).unwrap_or(0);
            let max_keep =
                spread_last_page((spread + 2).min(row_count.saturating_sub(1)), count, mode)
                    .unwrap_or(count.saturating_sub(1));
            let mut retained = VecDeque::with_capacity(self.page_queue.len());
            while let Some(job) = self.page_queue.pop_front() {
                let keep = job.book_id == book_id
                    && job.key.page >= min_keep
                    && job.key.page <= max_keep
                    && (job.is_thumb
                        || (job.key.width_px == current_key.width_px
                            && job.key.height_px == current_key.height_px));
                if keep {
                    retained.push_back(job);
                } else {
                    self.page_jobs.remove(&(job.book_id, job.key));
                }
            }
            self.page_queue = retained;
        }

        // Collect jobs to enqueue without holding &mut reader borrow across self.enqueue_page_job
        let mut front_jobs = Vec::new();
        let mut back_jobs = Vec::new();
        if let Some(reader) = self.reader.as_ref() {
            for &(page, key) in &visible_keys {
                if reader.failed_page_keys.contains(&key) {
                    continue;
                }
                let thumb_key = PageKey {
                    page,
                    width_px: L2_THUMB_WIDTH_PX,
                    height_px: thumb_h,
                    clip: None,
                };
                // With Lanczos3, DjVu thumbnails decode at full native resolution and cost
                // nearly as much as sharp pages, so render visible DjVu pages sharp directly.
                if !is_djvu
                    && !reader.page_cache.l1.contains(&key)
                    && !reader.page_cache.l2_thumbs.contains(&page)
                    && let Some(job) = self.make_page_job(reader, generation, thumb_key, true)
                {
                    front_jobs.push(job);
                }
                if !reader.page_cache.l1.contains(&key)
                    && let Some(job) = self.make_page_job(reader, generation, key, false)
                {
                    front_jobs.push(job);
                }
            }

            let est_w = current_key
                .clip
                .map_or(current_key.width_px, |c| (c.right - c.left).max(1) as u32);
            let est_h = current_key
                .clip
                .map_or(current_key.height_px, |c| (c.bottom - c.top).max(1) as u32);
            let est_bytes = (est_w as usize)
                .saturating_mul(est_h as usize)
                .saturating_mul(4)
                .max(1);
            let l1_slots = (reader.page_cache.l1_max_bytes() / est_bytes)
                .clamp(L1_PAGE_CACHE_MIN_ENTRIES, reader.page_cache.l1.cap().get());

            let prefetch_neighbors_l1 = continuous
                || (current_key.width_px <= CLIP_THRESHOLD_PX as u32
                    && current_key.height_px <= CLIP_THRESHOLD_PX as u32);
            let max_l1_neighbors = if prefetch_neighbors_l1 {
                l1_slots.saturating_sub(visible_keys.len())
            } else {
                0
            };

            let mut neighbors = Vec::new();
            let row_count = spread_count(count, mode);
            let mut push_spread = |target: usize| {
                let (left, right) = spread_pages(target, count, mode);
                for page in left.into_iter().chain(right) {
                    if !visible_pages.contains(&page) && !neighbors.contains(&page) {
                        neighbors.push(page);
                    }
                }
            };
            if spread + 1 < row_count {
                push_spread(spread + 1);
            }
            if spread > 0 {
                push_spread(spread - 1);
            }
            if spread + 2 < row_count {
                push_spread(spread + 2);
            }
            if !mode.two_page() && continuous && current + 3 < count && l1_slots >= 5 {
                neighbors.push(current + 3);
            }

            for (idx, n_page) in neighbors.into_iter().enumerate() {
                let n_thumb = PageKey {
                    page: n_page,
                    width_px: L2_THUMB_WIDTH_PX,
                    height_px: thumb_h,
                    clip: None,
                };
                let skip_djvu_thumb = is_djvu && idx < max_l1_neighbors;
                if !skip_djvu_thumb
                    && !reader.page_cache.l2_thumbs.contains(&n_page)
                    && let Some(job) = self.make_page_job(reader, generation, n_thumb, true)
                {
                    back_jobs.push(job);
                }
                if idx < max_l1_neighbors
                    && let Some(n_key) = self.page_key_for(reader, n_page, false)
                    && !reader.page_cache.l1.contains(&n_key)
                    && !reader.failed_page_keys.contains(&n_key)
                    && let Some(job) = self.make_page_job(reader, generation, n_key, false)
                {
                    back_jobs.push(job);
                }
            }
        }

        for job in front_jobs.into_iter().rev() {
            self.enqueue_page_job(job, true);
        }
        for job in back_jobs {
            self.enqueue_page_job(job, false);
        }
        self.pump_page_jobs(cx);
    }

    pub(crate) fn pump_page_jobs(&mut self, cx: &mut Context<Self>) {
        let Some((live_gen, live_page, current_book_id, kind, mode)) =
            self.reader.as_ref().map(|r| {
                (
                    r.nav_generation.clone(),
                    r.active_page.clone(),
                    r.book_id,
                    fixed_kind(&r.doc),
                    if r.presentation {
                        SpreadMode::Single
                    } else {
                        r.spread
                    },
                )
            })
        else {
            return;
        };
        let limit = match kind {
            Some(crate::doc::FixedKind::Djvu) => 1,
            _ => 2,
        };
        while self.page_workers < limit {
            let Some(job) = self.page_queue.pop_front() else {
                break;
            };
            let job_key = (job.book_id, job.key);
            if !self.page_jobs.contains(&job_key) {
                continue;
            }
            let cur_page = live_page.load(Ordering::Relaxed);
            if job.book_id != current_book_id
                || !page_within_prefetch_window(job.key.page, cur_page, mode)
            {
                self.page_jobs.remove(&job_key);
                continue;
            }
            self.page_workers += 1;
            let gen_ref = live_gen.clone();
            let page_ref = live_page.clone();
            let bg = cx.background_executor().clone();
            let task = cx.background_spawn(async move {
                // Short debounce on background neighbor prefetch so rapid scrolling skips stale pages
                let active_p = page_ref.load(Ordering::Relaxed);
                if !job.is_thumb
                    && spread_of_page(job.key.page, mode) != spread_of_page(active_p, mode)
                {
                    bg.timer(Duration::from_millis(16)).await;
                }
                let latest_gen = gen_ref.load(Ordering::Relaxed);
                let latest_page = page_ref.load(Ordering::Relaxed);
                if !page_within_prefetch_window(job.key.page, latest_page, mode)
                    || (!job.is_thumb
                        && spread_of_page(job.key.page, mode) != spread_of_page(latest_page, mode)
                        && job.generation + 1 < latest_gen)
                {
                    return (job, Ok(None));
                }

                let full_w = job.key.width_px.max(1);
                let full_h = job.key.height_px.max(1);
                let clip_tuple = job.key.clip.map(|c| (c.left, c.top, c.right, c.bottom));

                let started = std::time::Instant::now();
                let result = match job.kind {
                    crate::doc::FixedKind::Pdf => crate::doc::pdf::render_page_image(
                        &job.path,
                        job.session.as_ref(),
                        job.key.page,
                        full_w,
                        full_h,
                        clip_tuple,
                        job.lcd_text,
                    )
                    .map(Some),
                    crate::doc::FixedKind::Djvu => {
                        crate::doc::djvu::render_page_image(&job.path, job.key.page, full_w)
                            .map(Some)
                    }
                    crate::doc::FixedKind::Slides => Ok(None),
                };
                if matches!(result, Ok(Some(_))) {
                    if job.is_thumb {
                        crate::telemetry::record_preview_render(started.elapsed());
                    } else {
                        crate::telemetry::record_page_render(started.elapsed());
                    }
                }
                (job, result)
            });
            cx.spawn(async move |this, cx| {
                let (job, result) = task.await;
                this.update(cx, |app, cx| {
                    app.page_workers = app.page_workers.saturating_sub(1);
                    app.page_jobs.remove(&(job.book_id, job.key));
                    let job_book_id = job.book_id;
                    let matches_current_book = app
                        .reader
                        .as_ref()
                        .is_some_and(|reader| reader.book_id == job_book_id);
                    if matches_current_book {
                        let matches_current_page = app.reader.as_ref().is_some_and(|reader| {
                            reader.book_id == job_book_id && reader.page == job.key.page
                        });
                        if let Some(reader) = app.reader.as_mut() {
                            let mode = if reader.presentation {
                                SpreadMode::Single
                            } else {
                                reader.spread
                            };
                            match result {
                                Ok(Some(render_img)) => {
                                    if job.is_thumb {
                                        reader.page_cache.insert_l2(job.key.page, render_img);
                                    } else if page_within_prefetch_window(
                                        job.key.page,
                                        reader.page,
                                        mode,
                                    ) {
                                        reader.page_cache.insert_l1(job.key, render_img);
                                        if matches_current_page {
                                            reader.image_error = None;
                                        }
                                    }
                                }
                                Ok(None) => {}
                                Err(err) => {
                                    if !job.is_thumb {
                                        reader.failed_page_keys.insert(job.key);
                                        if matches_current_page {
                                            reader.image_error = Some(err);
                                        }
                                    }
                                }
                            }
                        }
                    } else {
                        drop((job, result));
                        app.flush_pending_disk_cache_cleanups(cx);
                        trim_allocator_heap();
                    }
                    app.pump_page_jobs(cx);
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
    }

    pub(crate) fn continuous_page_metrics(
        fixed: &crate::doc::FixedDoc,
        zoom: f32,
        window: &Window,
        mode: SpreadMode,
    ) -> (f32, f32) {
        let viewport = window.viewport_size();
        if fixed.kind == crate::doc::FixedKind::Slides {
            let (_, _, width, height) =
                Self::slide_page_layout(zoom, window.scale_factor(), viewport, false, mode);
            return (width, height);
        }
        let scale_factor = window.scale_factor().clamp(1.0, 4.0);
        let (_, _, width, height) =
            Self::page_layout(fixed, zoom, scale_factor, viewport, false, mode);
        (width, height)
    }

    pub(crate) fn continuous_visible_window(
        current: usize,
        page_count: usize,
        viewport_h: f32,
        page_h: f32,
        gap_y: f32,
    ) -> (usize, usize) {
        if page_count == 0 {
            return (0, 0);
        }
        let current = current.min(page_count.saturating_sub(1));
        let step = (page_h + gap_y).max(1.0);
        let after = ((viewport_h.max(1.0) / step).ceil() as usize).clamp(1, 3);
        let start = current.saturating_sub(1);
        let end = (current + after + 1).min(page_count);
        (start, end)
    }

    pub(crate) fn continuous_page_scroll_y(
        page: usize,
        page_h: f32,
        pad_y: f32,
        gap_y: f32,
    ) -> f32 {
        -(pad_y + page as f32 * (page_h + gap_y))
    }

    fn current_continuous_layout(
        reader: &ReaderState,
        window: &Window,
        mode: SpreadMode,
    ) -> (u32, u32, u32, u32, u32) {
        let viewport = window.viewport_size();
        (
            viewport.width.as_f32().round().max(1.0) as u32,
            viewport.height.as_f32().round().max(1.0) as u32,
            reader.zoom.to_bits(),
            window.scale_factor().clamp(1.0, 4.0).to_bits(),
            mode as u32,
        )
    }

    /// Keeps scroll offsets synchronized with `reader.page` when exiting
    /// fullscreen presentation asynchronously or when the continuous viewport
    /// resizes so virtualized continuous pages never drift into blank spacers.
    pub(crate) fn reconcile_layout_after_resize(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let is_fullscreen = window.is_fullscreen();
        let continuous = self.is_continuous();
        let Some(reader) = self.reader.as_mut() else {
            return;
        };
        if !continuous {
            if reader.presentation_exiting_fullscreen && !is_fullscreen {
                reader.presentation_exiting_fullscreen = false;
                self.schedule_center_page(cx);
            }
            return;
        }
        let mode = if reader.presentation {
            SpreadMode::Single
        } else {
            reader.spread
        };
        let crate::doc::Content::Fixed(fixed) = &reader.doc.content else {
            return;
        };
        let layout = Self::current_continuous_layout(reader, window, mode);
        if let Some(target_page) = reader.pending_continuous_page {
            let page = target_page.min(fixed.page_count.saturating_sub(1));
            let spread_index = spread_of_page(page, mode);
            let (_, page_h) = Self::continuous_page_metrics(fixed, reader.zoom, window, mode);
            let (pad_y, gap_y) = Self::continuous_spacing(window.scale_factor());
            let offset = Self::continuous_page_scroll_y(spread_index, page_h, pad_y, gap_y);
            reader
                .scroll
                .set_offset(point(gpui::px(0.), gpui::px(offset)));
            reader.continuous_layout = Some(layout);
            if !reader.presentation_exiting_fullscreen || !is_fullscreen {
                reader.pending_continuous_page = None;
                reader.presentation_exiting_fullscreen = false;
            }
        } else if reader.continuous_layout != Some(layout) {
            let x = if reader.continuous_layout.is_some() {
                reader.scroll.offset().x
            } else {
                gpui::px(0.)
            };
            let page = reader.page.min(fixed.page_count.saturating_sub(1));
            let spread_index = spread_of_page(page, mode);
            let (_, page_h) = Self::continuous_page_metrics(fixed, reader.zoom, window, mode);
            let (pad_y, gap_y) = Self::continuous_spacing(window.scale_factor());
            let offset = Self::continuous_page_scroll_y(spread_index, page_h, pad_y, gap_y);
            reader.scroll.set_offset(point(x, gpui::px(offset)));
            reader.continuous_layout = Some(layout);
        }
    }

    pub(crate) fn sync_continuous_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_continuous() {
            return;
        }
        let Some(reader) = self.reader.as_mut() else {
            return;
        };
        reader.pending_continuous_page = None;
        reader.presentation_exiting_fullscreen = false;
        let mode = if reader.presentation {
            SpreadMode::Single
        } else {
            reader.spread
        };
        let layout = Self::current_continuous_layout(reader, window, mode);
        reader.continuous_layout = Some(layout);
        let Some(fixed) = (match &reader.doc.content {
            crate::doc::Content::Fixed(fixed) => Some(fixed),
            _ => None,
        }) else {
            return;
        };
        let (_, page_height) = Self::continuous_page_metrics(fixed, reader.zoom, window, mode);
        let (pad_y, gap_y) = Self::continuous_spacing(window.scale_factor());
        let step = (page_height + gap_y).max(1.0);
        let offset = (-reader.scroll.offset().y.as_f32() - pad_y).max(0.0);
        let rows = spread_count(fixed.page_count, mode);
        if rows == 0 {
            return;
        }
        let spread_index = ((offset / step).floor() as usize).min(rows - 1);
        let page = spread_first_page(spread_index, fixed.page_count, mode).unwrap_or(0);
        let pos_pages = offset / step;
        let now = std::time::Instant::now();
        if let Some((prev_t, prev_pos)) = reader.last_scroll_sample {
            let dt = now.duration_since(prev_t).as_secs_f32();
            let dp = pos_pages - prev_pos;
            if dp.abs() > 0.001 {
                reader.scroll_direction = if dp > 0.0 { 1 } else { -1 };
            }
            // Only sample over a meaningful interval (>= 50ms) so a single mouse wheel
            // notch never looks like an ultra-fast scrollbar drag.
            if dt >= 0.05 {
                let inst_vel = (dp / dt).abs().min(100.0);
                reader.scroll_velocity = reader.scroll_velocity * 0.4 + inst_vel * 0.6;
                reader.last_scroll_sample = Some((now, pos_pages));
            }
        } else {
            reader.last_scroll_sample = Some((now, pos_pages));
        }
        let changed = reader.page != page;
        let is_fast_scroll =
            reader.scroll_velocity > crate::pdf_scheduler::FAST_SCROLL_VELOCITY_THRESHOLD;
        if changed {
            reader.page = page;
            reader.toc_hint = None;
            self.ensure_page_image(cx);
            if !is_fast_scroll {
                self.ensure_page_words(cx);
            }
            self.sync_progress();
            cx.notify();
        } else {
            self.ensure_page_image(cx);
        }
        self.schedule_pdf_scroll_settle(cx);
    }

    fn schedule_pdf_scroll_settle(&mut self, cx: &mut Context<Self>) {
        self.pdf_velocity_reset_gen = self.pdf_velocity_reset_gen.wrapping_add(1);
        let my_gen = self.pdf_velocity_reset_gen;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(120))
                .await;
            this.update(cx, |app, cx| {
                if app.pdf_velocity_reset_gen != my_gen {
                    return;
                }
                if let Some(reader) = app.reader.as_mut() {
                    reader.scroll_velocity = 0.0;
                    reader.last_scroll_sample = None;
                }
                app.update_pdf_viewport(cx);
                app.ensure_page_words(cx);
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn update_pdf_viewport(&mut self, cx: &mut Context<Self>) {
        let continuous = self.is_continuous();
        let vp_state = {
            let Some(reader) = self.reader.as_mut() else {
                return;
            };
            let crate::doc::Content::Fixed(fixed) = &reader.doc.content else {
                return;
            };
            if fixed.kind != crate::doc::FixedKind::Pdf {
                return;
            }
            let Some(session) = fixed.pdf_session.clone() else {
                return;
            };
            let count = fixed.page_count;
            if count == 0 {
                return;
            }
            let mode = if reader.presentation {
                SpreadMode::Single
            } else {
                reader.spread
            };
            let sf = reader.scale_factor.clamp(1.0, 4.0);
            let viewport = reader.viewport_size;
            let (width_px, height_px) = Self::page_render_dimensions(
                fixed,
                reader.zoom,
                sf,
                viewport,
                continuous && !reader.presentation,
                reader.presentation,
                mode,
            );
            let (_, _, display_w, display_h) =
                Self::page_layout(fixed, reader.zoom, sf, viewport, reader.presentation, mode);
            let phys_w = (display_w * sf).round().max(1.0) as u32;
            let lcd_text = width_px == phys_w && sf.fract() == 0.0;

            let (pad_y, gap_y) = Self::continuous_spacing(sf);
            let ui_scale = crate::ui::metrics::scale();
            let scroll_h = (viewport.height.as_f32() - 110.0 * ui_scale).max(200.0);
            let rows = spread_count(count, mode);
            let current = reader.page.min(count.saturating_sub(1));
            let current_row = spread_of_page(current, mode);

            let (win_start, win_end) = if continuous && !reader.presentation {
                Self::continuous_visible_window(current_row, rows, scroll_h, display_h, gap_y)
            } else {
                (current_row, (current_row + 1).min(rows))
            };

            let preview_size = |page: usize| -> (u32, u32) {
                let aspect = fixed.page_aspect(page);
                let w = crate::pdf_scheduler::PREVIEW_WIDTH_PX;
                let h = ((w as f32) * aspect).round().clamp(1.0, 1024.0) as u32;
                (w, h)
            };

            let make_sharp_target = |page: usize, allow_clip: bool| {
                let clip = if allow_clip && !(continuous && !reader.presentation) {
                    Self::compute_clip_rect(
                        fixed,
                        reader.zoom,
                        sf,
                        viewport,
                        reader.page_scroll.offset(),
                        width_px,
                        height_px,
                        false,
                        reader.presentation,
                        mode,
                        page,
                        count,
                    )
                } else {
                    None
                };
                crate::pdf_scheduler::PageRenderTarget {
                    key: PageKey {
                        page,
                        width_px,
                        height_px,
                        clip,
                    },
                    lcd_text,
                }
            };

            let mut visible_sharp = Vec::new();
            let mut visible_previews = Vec::new();
            let mut protected_pages = HashSet::new();

            let step = (display_h + gap_y).max(1.0);
            let cont_scroll_y = (-reader.scroll.offset().y.as_f32()).max(0.0);

            for row_idx in win_start..win_end {
                let row_y = pad_y + row_idx as f32 * step;
                let row_visible = if continuous && !reader.presentation {
                    row_y + display_h >= cont_scroll_y - 40.0
                        && row_y <= cont_scroll_y + scroll_h + 40.0
                } else {
                    row_idx == current_row
                };
                if !row_visible {
                    continue;
                }
                let (l, r) = spread_pages(row_idx, count, mode);
                for page in l.into_iter().chain(r) {
                    if protected_pages.insert(page) {
                        let target = make_sharp_target(page, true);
                        let _ = reader.page_cache.l1.get(&target.key);
                        let _ = reader.page_cache.l2_thumbs.get(&page);
                        visible_sharp.push(target);
                        let (pw, ph) = preview_size(page);
                        visible_previews.push((page, pw, ph));
                    }
                }
            }
            if visible_sharp.is_empty() {
                let (l, r) = spread_pages(current_row, count, mode);
                for page in l.into_iter().chain(r) {
                    if protected_pages.insert(page) {
                        let target = make_sharp_target(page, true);
                        let _ = reader.page_cache.l1.get(&target.key);
                        let _ = reader.page_cache.l2_thumbs.get(&page);
                        visible_sharp.push(target);
                        let (pw, ph) = preview_size(page);
                        visible_previews.push((page, pw, ph));
                    }
                }
            }

            let mut prefetch_forward_sharp = Vec::new();
            let mut prefetch_backward_sharp = Vec::new();
            let mut prefetch_previews = Vec::new();
            let dir = if reader.scroll_direction < 0 {
                -1isize
            } else {
                1isize
            };
            let push_spread_sharp =
                |target_row: isize,
                 out: &mut Vec<crate::pdf_scheduler::PageRenderTarget>,
                 previews: &mut Vec<(usize, u32, u32)>| {
                    if target_row < 0 || target_row >= rows as isize {
                        return;
                    }
                    let (l, r) = spread_pages(target_row as usize, count, mode);
                    for page in l.into_iter().chain(r) {
                        if protected_pages.contains(&page) || out.iter().any(|t| t.key.page == page)
                        {
                            continue;
                        }
                        out.push(make_sharp_target(page, false));
                        let (pw, ph) = preview_size(page);
                        previews.push((page, pw, ph));
                    }
                };
            let est_unclipped_bytes = (width_px as u64)
                .saturating_mul(height_px as u64)
                .saturating_mul(4);
            let allow_sharp_prefetch = width_px <= CLIP_THRESHOLD_PX as u32
                && height_px <= CLIP_THRESHOLD_PX as u32
                && est_unclipped_bytes <= MAX_PREFETCH_SHARP_BYTES;
            let mut dummy_sharp = Vec::new();
            push_spread_sharp(
                current_row as isize + dir,
                if allow_sharp_prefetch {
                    &mut prefetch_forward_sharp
                } else {
                    &mut dummy_sharp
                },
                &mut prefetch_previews,
            );
            push_spread_sharp(
                current_row as isize + dir * 2,
                if allow_sharp_prefetch {
                    &mut prefetch_forward_sharp
                } else {
                    &mut dummy_sharp
                },
                &mut prefetch_previews,
            );
            push_spread_sharp(
                current_row as isize - dir,
                if allow_sharp_prefetch {
                    &mut prefetch_backward_sharp
                } else {
                    &mut dummy_sharp
                },
                &mut prefetch_previews,
            );

            reader.active_pdf_pages = protected_pages;
            crate::pdf_scheduler::ViewportState {
                book_id: reader.book_id,
                session: Some(session),
                visible_sharp,
                visible_previews,
                prefetch_forward_sharp,
                prefetch_backward_sharp,
                prefetch_previews,
                scroll_velocity: reader.scroll_velocity,
                scroll_direction: reader.scroll_direction,
            }
        };

        self.pdf_scheduler.update_viewport(vp_state);
        self.ensure_pdf_pump(cx);
    }

    fn ensure_pdf_pump(&mut self, cx: &mut Context<Self>) {
        if self.pdf_pump_active {
            return;
        }
        self.pdf_pump_active = true;
        cx.spawn(async move |this, cx| {
            loop {
                let keep_going = this
                    .update(cx, |app, cx| {
                        let events = app.pdf_scheduler.drain_events();
                        let mut changed = false;
                        for ev in events {
                            match ev {
                                crate::pdf_scheduler::RenderEvent::SharpReady {
                                    book_id,
                                    key,
                                    image,
                                } => {
                                    let evicted = if let Some(reader) = app.reader.as_mut()
                                        && reader.book_id == book_id
                                    {
                                        changed = true;
                                        if reader.page == key.page {
                                            reader.image_error = None;
                                        }
                                        reader.page_cache.insert_l1_protected(
                                            key,
                                            image,
                                            &reader.active_pdf_pages,
                                        )
                                    } else {
                                        Vec::new()
                                    };
                                    for k in evicted {
                                        app.pdf_scheduler.mark_sharp_evicted(book_id, k);
                                    }
                                }
                                crate::pdf_scheduler::RenderEvent::PreviewReady {
                                    book_id,
                                    page,
                                    image,
                                } => {
                                    let evicted = if let Some(reader) = app.reader.as_mut()
                                        && reader.book_id == book_id
                                    {
                                        changed = true;
                                        reader.page_cache.insert_l2_protected(
                                            page,
                                            image,
                                            &reader.active_pdf_pages,
                                        )
                                    } else {
                                        Vec::new()
                                    };
                                    for p in evicted {
                                        app.pdf_scheduler.mark_preview_evicted(book_id, p);
                                    }
                                }
                                crate::pdf_scheduler::RenderEvent::SharpError {
                                    book_id,
                                    key,
                                    error,
                                } => {
                                    if let Some(reader) = app.reader.as_mut()
                                        && reader.book_id == book_id
                                        && reader.page == key.page
                                    {
                                        reader.image_error = Some(error);
                                        changed = true;
                                    }
                                }
                            }
                        }
                        if changed {
                            cx.notify();
                        }
                        let more = app.pdf_scheduler.has_pending_or_active();
                        if !more {
                            app.pdf_pump_active = false;
                            trim_allocator_heap();
                            if std::env::var_os("IRIS_MEM_LOG").is_some() {
                                crate::telemetry::log_snapshot("pdf-idle");
                            }
                        }
                        more
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(2))
                    .await;
            }
        })
        .detach();
    }

    pub(crate) fn toggle_continuous(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let enabled = !self.library.settings.continuous;
        self.library.settings.continuous = enabled;
        if let Some(reader) = self.reader.as_mut()
            && let Some(fixed) = (match &reader.doc.content {
                crate::doc::Content::Fixed(fixed) => Some(fixed),
                _ => None,
            })
        {
            let mode = if reader.presentation {
                SpreadMode::Single
            } else {
                reader.spread
            };
            reader.pending_continuous_page = None;
            reader.presentation_exiting_fullscreen = false;
            if enabled {
                let spread_index = spread_of_page(reader.page, mode);
                let (_, page_h) = Self::continuous_page_metrics(fixed, reader.zoom, window, mode);
                let (pad_y, gap_y) = Self::continuous_spacing(window.scale_factor());
                let offset = Self::continuous_page_scroll_y(spread_index, page_h, pad_y, gap_y);
                reader
                    .scroll
                    .set_offset(point(gpui::px(0.), gpui::px(offset)));
                reader.continuous_layout =
                    Some(Self::current_continuous_layout(reader, window, mode));
                self.ensure_page_words(cx);
            } else {
                reader.continuous_layout = None;
                let page = reader.page;
                self.jump_to_page(page, cx);
            }
        }
        self.schedule_save(cx);
        cx.notify();
    }

    pub(crate) fn continuous_zoom_scroll_y(
        old_scroll_y: f32,
        scroll_h: f32,
        pad_y: f32,
        old_step: f32,
        new_step: f32,
        max_y: f32,
        scale_factor: f32,
    ) -> f32 {
        if max_y <= 0.0 {
            return 0.0;
        }
        let old_y = old_scroll_y.max(0.0);
        let center_y = (old_y + scroll_h * 0.5 - pad_y).max(0.0);
        Self::snap_to_device_pixel(
            pad_y + center_y * (new_step / old_step.max(1.0)) - scroll_h * 0.5,
            scale_factor,
        )
        .clamp(0.0, max_y)
    }

    pub(crate) fn zoom_scroll_axis(
        old_offset: f32,
        scroll_dim: f32,
        old_frame_dim: f32,
        new_frame_dim: f32,
        scale_factor: f32,
    ) -> f32 {
        let max_new = (new_frame_dim - scroll_dim).max(0.0);
        if max_new <= 0.0 {
            return 0.0;
        }
        let old_max = (old_frame_dim - scroll_dim).max(0.0);
        if old_max <= 0.5 {
            return Self::snap_to_device_pixel(max_new * 0.5, scale_factor).clamp(0.0, max_new);
        }
        let old_pos = old_offset.clamp(0.0, old_max);
        let center = old_pos + scroll_dim * 0.5;
        Self::snap_to_device_pixel(
            center * (new_frame_dim / old_frame_dim.max(1.0)) - scroll_dim * 0.5,
            scale_factor,
        )
        .clamp(0.0, max_new)
    }

    pub(crate) fn set_reader_zoom(
        &mut self,
        new_zoom: f32,
        window: Option<&Window>,
        cx: &mut Context<Self>,
    ) {
        let new_zoom = new_zoom.clamp(MIN_READER_ZOOM, MAX_READER_ZOOM);
        let Some((book_id, old_zoom, fixed, source, current_page, mode)) =
            self.reader.as_ref().map(|reader| {
                let fixed = match &reader.doc.content {
                    crate::doc::Content::Fixed(fixed) => Some(fixed.clone()),
                    _ => None,
                };
                let source = fixed
                    .as_ref()
                    .and_then(|fixed| fixed.source.clone())
                    .or_else(|| {
                        self.book_by_id(reader.book_id)
                            .map(|book| book.path.clone())
                    });
                let mode = self.effective_spread_mode(reader);
                (
                    reader.book_id,
                    reader.zoom,
                    fixed,
                    source,
                    reader.page,
                    mode,
                )
            })
        else {
            return;
        };
        if (old_zoom - new_zoom).abs() < 0.0005 {
            return;
        }

        let _ = (source, current_page);
        if let Some(fixed) = fixed.as_ref()
            && fixed.kind != crate::doc::FixedKind::Slides
            && let Some(reader) = self.reader.as_ref()
        {
            let continuous = self.library.settings.continuous && !reader.presentation;
            let (old_w, old_h) = Self::page_render_dimensions(
                fixed,
                old_zoom,
                reader.scale_factor,
                reader.viewport_size,
                continuous,
                reader.presentation,
                mode,
            );
            let (new_w, new_h) = Self::page_render_dimensions(
                fixed,
                new_zoom,
                reader.scale_factor,
                reader.viewport_size,
                continuous,
                reader.presentation,
                mode,
            );
            if (new_w, new_h) != (old_w, old_h) {
                let mut retained = VecDeque::with_capacity(self.page_queue.len());
                while let Some(job) = self.page_queue.pop_front() {
                    if job.book_id == book_id
                        && !job.is_thumb
                        && (job.key.width_px != new_w || job.key.height_px != new_h)
                    {
                        self.page_jobs.remove(&(job.book_id, job.key));
                    } else {
                        retained.push_back(job);
                    }
                }
                self.page_queue = retained;
            }
        }

        let continuous = self.is_continuous();
        let mut continuous_page_changed = false;
        if let Some(reader) = self.reader.as_mut() {
            reader.zoom = new_zoom;
            reader.image_error = None;
            if fixed.is_none()
                && matches!(reader.doc.content, crate::doc::Content::Flow(_))
                && reader.doc.format == Format::Markdown
            {
                let old_scale = old_zoom.clamp(MIN_READER_ZOOM, MAX_READER_ZOOM);
                let new_scale = new_zoom.clamp(MIN_READER_ZOOM, MAX_READER_ZOOM);
                if let Some(window) = window {
                    let viewport = window.viewport_size();
                    let sf = window.scale_factor().clamp(1.0, 4.0);
                    let ui_scale = crate::ui::metrics::scale();
                    let viewport_w = viewport.width.as_f32().max(320.0);
                    let scroll_h = (viewport.height.as_f32() - 110.0 * ui_scale).max(280.0);
                    let base_col = base_markdown_column_width(viewport_w);
                    let old_col = (base_col * old_scale).max(200.0);
                    let new_col = (base_col * new_scale).max(200.0);
                    let old_frame_w = Self::snap_centered_frame_dim(
                        viewport_w,
                        old_col + 48.0 * old_scale,
                        old_col,
                        sf,
                    );
                    let new_frame_w = Self::snap_centered_frame_dim(
                        viewport_w,
                        new_col + 48.0 * new_scale,
                        new_col,
                        sf,
                    );
                    let old_offset = reader.scroll.offset();
                    let old_y = (-old_offset.y.as_f32()).max(0.0);
                    let center_y = old_y + scroll_h * 0.5;
                    let new_y = Self::snap_to_device_pixel(
                        (center_y * (new_scale / old_scale) - scroll_h * 0.5).max(0.0),
                        sf,
                    );
                    let max_x = (new_frame_w - viewport_w).max(0.0);
                    let new_x = if max_x <= 0.0 {
                        0.0
                    } else if old_frame_w <= viewport_w + 0.5 {
                        Self::snap_to_device_pixel(max_x * 0.5, sf).clamp(0.0, max_x)
                    } else {
                        let old_x = (-old_offset.x.as_f32()).max(0.0);
                        let center_x = old_x + viewport_w * 0.5;
                        Self::snap_to_device_pixel(
                            center_x * (new_frame_w / old_frame_w) - viewport_w * 0.5,
                            sf,
                        )
                        .clamp(0.0, max_x)
                    };
                    reader
                        .scroll
                        .set_offset(point(gpui::px(-new_x), gpui::px(-new_y)));
                }
                reader.flow_layout_key = None;
                reader.flow_section_heights.clear();
                reader.flow_heights_measured = false;
            }
            if let (Some(fixed), Some(window)) = (fixed.as_ref(), window) {
                let viewport = window.viewport_size();
                let sf = window.scale_factor().clamp(1.0, 4.0);
                let scale = crate::ui::metrics::scale();
                let scroll_h = (viewport.height.as_f32() - 110.0 * scale).max(280.0);
                let viewport_w = viewport.width.as_f32().max(320.0);
                if continuous {
                    let (old_w, old_h) =
                        Self::continuous_page_metrics(fixed, old_zoom, window, mode);
                    let (new_w, new_h) =
                        Self::continuous_page_metrics(fixed, new_zoom, window, mode);
                    let (pad_y, gap_y) = Self::continuous_spacing(sf);
                    let old_step = (old_h + gap_y).max(1.0);
                    let new_step = (new_h + gap_y).max(1.0);
                    let old_offset = reader.scroll.offset();
                    let rows = spread_count(fixed.page_count, mode);
                    let content_h = (rows as f32 * new_step - gap_y + pad_y * 2.0).max(0.0);
                    let max_y = (content_h - scroll_h).max(0.0);
                    let new_y = Self::continuous_zoom_scroll_y(
                        -old_offset.y.as_f32(),
                        scroll_h,
                        pad_y,
                        old_step,
                        new_step,
                        max_y,
                        sf,
                    );

                    let old_spread_w = spread_width(old_w, mode);
                    let new_spread_w = spread_width(new_w, mode);
                    let (old_frame_w, new_frame_w) = if fixed.kind == crate::doc::FixedKind::Slides
                    {
                        (
                            viewport_w.max(old_spread_w + 36.0),
                            viewport_w.max(new_spread_w + 36.0),
                        )
                    } else {
                        (
                            Self::snap_centered_frame_dim(
                                viewport_w,
                                old_spread_w + 36.0,
                                old_spread_w,
                                sf,
                            ),
                            Self::snap_centered_frame_dim(
                                viewport_w,
                                new_spread_w + 36.0,
                                new_spread_w,
                                sf,
                            ),
                        )
                    };
                    let new_x = Self::zoom_scroll_axis(
                        -old_offset.x.as_f32(),
                        viewport_w,
                        old_frame_w,
                        new_frame_w,
                        sf,
                    );
                    reader
                        .scroll
                        .set_offset(point(gpui::px(-new_x), gpui::px(-new_y)));
                    if rows > 0 {
                        let spread_index =
                            (((new_y - pad_y).max(0.0) / new_step).floor() as usize).min(rows - 1);
                        let new_page =
                            spread_first_page(spread_index, fixed.page_count, mode).unwrap_or(0);
                        if reader.page != new_page {
                            reader.page = new_page;
                            reader.toc_hint = None;
                            continuous_page_changed = true;
                        }
                    }
                    reader.pending_continuous_page = None;
                    reader.presentation_exiting_fullscreen = false;
                    reader.continuous_layout =
                        Some(Self::current_continuous_layout(reader, window, mode));
                } else {
                    let (scroll_w, scroll_h, old_frame_w, old_frame_h) =
                        if fixed.kind == crate::doc::FixedKind::Slides {
                            Self::slide_page_frame_size(
                                old_zoom,
                                sf,
                                viewport,
                                reader.presentation,
                                mode,
                            )
                        } else {
                            Self::page_spread_frame_size(
                                fixed,
                                old_zoom,
                                sf,
                                viewport,
                                reader.presentation,
                                mode,
                            )
                        };
                    let (_, _, new_frame_w, new_frame_h) =
                        if fixed.kind == crate::doc::FixedKind::Slides {
                            Self::slide_page_frame_size(
                                new_zoom,
                                sf,
                                viewport,
                                reader.presentation,
                                mode,
                            )
                        } else {
                            Self::page_spread_frame_size(
                                fixed,
                                new_zoom,
                                sf,
                                viewport,
                                reader.presentation,
                                mode,
                            )
                        };
                    let old_offset = reader.page_scroll.offset();
                    let new_x = Self::zoom_scroll_axis(
                        -old_offset.x.as_f32(),
                        scroll_w,
                        old_frame_w,
                        new_frame_w,
                        sf,
                    );
                    let new_y = Self::zoom_scroll_axis(
                        -old_offset.y.as_f32(),
                        scroll_h,
                        old_frame_h,
                        new_frame_h,
                        sf,
                    );
                    reader
                        .page_scroll
                        .set_offset(point(gpui::px(-new_x), gpui::px(-new_y)));
                }
            }
        }
        if continuous_page_changed {
            self.sync_progress();
        }
        self.ensure_page_image(cx);
        cx.notify();
    }

    pub(crate) fn on_reader_wheel(
        &mut self,
        event: &gpui::ScrollEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let delta_px = event.delta.pixel_delta(gpui::px(40.));
        let dx = delta_px.x.as_f32();
        let delta = delta_px.y.as_f32();
        if self.settings_open || self.reader_panel != ReaderPanel::None || self.reader.is_none() {
            return false;
        }
        if delta == 0.0 && dx == 0.0 {
            return false;
        }
        if event.modifiers.control {
            if delta == 0.0 {
                return false;
            }
            let zoom_in = delta > 0.0;
            let flow_format = self.reader.as_ref().and_then(|reader| {
                matches!(reader.doc.content, crate::doc::Content::Flow(_))
                    .then_some(reader.doc.format)
            });
            if let Some(format) = flow_format
                && format != Format::Markdown
            {
                {
                    let settings = &mut self.library.settings;
                    if format == Format::Source {
                        if zoom_in {
                            settings.increase_code_font();
                        } else {
                            settings.decrease_code_font();
                        }
                    } else if zoom_in {
                        settings.increase_font();
                    } else {
                        settings.decrease_font();
                    }
                }
                self.save();
                cx.notify();
                return true;
            }
            let next_zoom = self
                .reader
                .as_ref()
                .map(|reader| {
                    let factor = if zoom_in { 1.1 } else { 0.9 };
                    reader.zoom * factor
                })
                .unwrap_or(1.0);
            self.set_reader_zoom(next_zoom, Some(window), cx);
            return true;
        }
        let Some(reader) = self.reader.as_mut() else {
            return false;
        };
        if matches!(reader.doc.content, crate::doc::Content::Flow(_)) {
            if let Some(h_delta) = horizontal_wheel_delta(event.modifiers.shift, dx, delta) {
                if reader.doc.format == Format::Source {
                    let max_x = source_scroll_max_x(reader).unwrap_or(0.0);
                    let next_x = if max_x > 0.5 && h_delta != 0.0 {
                        Some((reader.source_scroll_x - h_delta).clamp(0.0, max_x))
                    } else {
                        None
                    };
                    if let Some(next_x) = next_x {
                        self.set_source_scroll_x(next_x);
                        cx.notify();
                    }
                    return true;
                }
                if scroll_handle_horizontally(&reader.scroll, h_delta) {
                    cx.notify();
                    return true;
                }
                return false;
            }
            let dy = delta.clamp(-160.0, 160.0);
            let max = reader.scroll.max_offset().y;
            let offset = reader.scroll.offset();
            let next = (offset.y + px(dy)).clamp(-max, px(0.));
            reader.scroll.set_offset(point(offset.x, next));
            cx.notify();
            return true;
        }
        if matches!(reader.doc.content, crate::doc::Content::Sheets(_)) {
            if let Some(h_delta) = horizontal_wheel_delta(event.modifiers.shift, dx, delta)
                && scroll_handle_horizontally(&reader.sheet_scroll, h_delta)
            {
                cx.notify();
                return true;
            }
            let dy = delta.clamp(-160.0, 160.0);
            let max = reader.sheet_scroll.max_offset().y;
            let offset = reader.sheet_scroll.offset().y;
            let next = (offset + px(dy)).clamp(-max, px(0.));
            if next != offset {
                reader.sheet_scroll.set_offset(point(px(0.), next));
                cx.notify();
                return true;
            }
            let count = match &reader.doc.content {
                crate::doc::Content::Sheets(sheets) => sheets.sheets.len(),
                _ => 0,
            };
            if dy < 0.0 && reader.sheet_index + 1 < count {
                reader.sheet_index += 1;
                reader.sheet_selection = None;
                reader.sheet_scroll.set_offset(point(px(0.), px(0.)));
                cx.notify();
                return true;
            }
            if dy > 0.0 && reader.sheet_index > 0 {
                reader.sheet_index -= 1;
                reader.sheet_selection = None;
                reader.sheet_scroll.set_offset(point(px(0.), px(0.)));
                cx.notify();
                return true;
            }
            return true;
        }
        if !matches!(reader.doc.content, crate::doc::Content::Fixed(_)) {
            return false;
        }
        let continuous = self.library.settings.continuous && !reader.presentation;
        let mode = if reader.presentation {
            SpreadMode::Single
        } else {
            reader.spread
        };
        if let Some(h_delta) = horizontal_wheel_delta(event.modifiers.shift, dx, delta) {
            let handle = if continuous {
                &reader.scroll
            } else {
                &reader.page_scroll
            };
            if scroll_handle_horizontally(handle, h_delta) {
                cx.notify();
                return true;
            }
        }
        if continuous {
            let sf = window.scale_factor().clamp(1.0, 4.0);
            let dy = (delta * 1.6).clamp(-260.0, 260.0);
            let max = reader.scroll.max_offset().y;
            let offset = reader.scroll.offset();
            let snapped_y = Self::snap_to_device_pixel(offset.y.as_f32() + dy, sf);
            reader.scroll.set_offset(point(
                offset.x,
                gpui::px(snapped_y).clamp(-max, gpui::px(0.)),
            ));
            self.sync_continuous_page(window, cx);
            cx.notify();
            return true;
        }
        if event.modifiers.shift && reader.zoom > 1.001 {
            return false;
        }
        reader.wheel_accum += delta;
        if reader.wheel_accum.abs() >= 24.0 {
            let forward = reader.wheel_accum < 0.0;
            reader.wheel_accum = 0.0;
            let count = fixed_page_count(&reader.doc);
            let target = spread_step_page(reader.page, count, mode, forward);
            if target != reader.page {
                self.jump_to_page(target, cx);
            } else {
                cx.notify();
            }
        }
        true
    }

    pub(crate) fn on_keystroke(
        &mut self,
        event: &KeystrokeEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let keystroke = &event.keystroke;
        let key = keystroke.key.as_str();
        let mods = keystroke.modifiers;
        let query_focused = self
            .reader_search
            .read(cx)
            .focus_handle()
            .is_focused(window)
            || self
                .library_search
                .read(cx)
                .focus_handle()
                .is_focused(window);

        if mods.control && key.eq_ignore_ascii_case("q") {
            cx.quit();
            return;
        }
        if mods.control && (key == "," || key == "<") {
            if self.settings_open {
                self.close_settings(window, cx);
            } else {
                self.open_settings(window, cx);
            }
            return;
        }
        if self.settings_open {
            if key == "escape" {
                self.close_settings(window, cx);
            }
            return;
        }
        if key == "tab" && !mods.control && !mods.alt && !mods.platform && !mods.function {
            if Self::can_toggle_sidebar_with_tab(
                self.screen,
                self.settings_open,
                self.book_menu.is_some(),
            ) {
                self.toggle_sidebar(cx);
            }
            return;
        }
        if mods.control && key.eq_ignore_ascii_case("f") {
            match self.screen {
                Screen::Reader if self.reader.is_some() => {
                    self.open_panel(ReaderPanel::Search, window, cx);
                }
                Screen::Library => {
                    let handle = self.library_search.read(cx).focus_handle();
                    handle.focus(window, cx);
                }
                _ => {}
            }
            return;
        }
        if self.screen == Screen::Reader && !query_focused {
            let (page_selected, flow_selected, sheet_selected, is_flow_or_slides, is_sheets) = self
                .reader
                .as_ref()
                .map(|reader| {
                    let is_flow = matches!(reader.doc.content, crate::doc::Content::Flow(_));
                    let is_slides = matches!(
                        reader.doc.content,
                        crate::doc::Content::Fixed(ref fixed) if fixed.kind == crate::doc::FixedKind::Slides
                    );
                    (
                        reader.page_selection.is_some(),
                        reader.flow_selection.anchor.is_some(),
                        reader.sheet_selection.is_some(),
                        is_flow || is_slides,
                        matches!(reader.doc.content, crate::doc::Content::Sheets(_)),
                    )
                })
                .unwrap_or((false, false, false, false, false));
            if mods.control && key.eq_ignore_ascii_case("c") {
                if page_selected {
                    self.copy_page_selection(cx);
                    return;
                }
                if flow_selected {
                    self.copy_flow_selection(cx);
                    return;
                }
                if sheet_selected {
                    self.copy_sheet_selection(cx);
                    return;
                }
            }
            if mods.control && key.eq_ignore_ascii_case("a") {
                if is_flow_or_slides {
                    self.select_all_flow(cx);
                } else if is_sheets {
                    self.select_all_sheet(cx);
                } else {
                    self.select_all_page(cx);
                }
                return;
            }
        }
        if mods.control && key.eq_ignore_ascii_case("b") && self.screen == Screen::Reader {
            self.add_bookmark(cx);
            return;
        }
        if mods.control && key.eq_ignore_ascii_case("o") && self.screen == Screen::Library {
            self.pick_files(cx);
            return;
        }
        if (key == "f5" || key == "f11")
            && !mods.control
            && !mods.alt
            && !mods.platform
            && !mods.function
            && self.screen == Screen::Reader
            && !query_focused
            && self.book_menu.is_none()
            && self
                .reader
                .as_ref()
                .is_some_and(|r| matches!(r.doc.content, crate::doc::Content::Fixed(_)))
        {
            self.toggle_presentation(window, cx);
            return;
        }
        if key == "escape" {
            if let Some(reader) = self.reader.as_mut()
                && reader.pan.take().is_some()
            {
                cx.notify();
                return;
            }
            if self.is_presentation() {
                self.exit_presentation(window, cx);
                return;
            }
            if self.has_text_selection() {
                self.clear_text_selection(cx);
                return;
            }
            if self.book_menu.is_some() {
                self.book_menu = None;
            } else if self.reader_panel != ReaderPanel::None {
                self.close_panel(window, cx);
                return;
            } else if self.screen == Screen::Reader {
                self.back_to_library(window, cx);
                return;
            } else if self.nav == NavSection::Folder && self.navigate_folder_up(cx) {
                return;
            } else if self.format_filter.is_some()
                || self.author_filter.is_some()
                || self.nav != NavSection::All
            {
                self.clear_filters(cx);
            }
            cx.notify();
            return;
        }
        if key == "backspace"
            && !mods.control
            && !mods.alt
            && !mods.platform
            && !mods.function
            && self.screen == Screen::Library
            && !query_focused
            && self.book_menu.is_none()
            && self.navigate_folder_up(cx)
        {
            return;
        }

        if self.screen != Screen::Reader || self.reader.is_none() || query_focused {
            return;
        }
        if self.book_menu.is_some() {
            return;
        }

        if mods.control && !mods.alt && !mods.platform {
            let zoom_action = match key {
                "=" | "+" => Some(1),
                "-" | "_" => Some(-1),
                "0" => Some(0),
                _ => None,
            };
            if let Some(action) = zoom_action {
                let flow_format = self.reader.as_ref().and_then(|reader| {
                    matches!(reader.doc.content, crate::doc::Content::Flow(_))
                        .then_some(reader.doc.format)
                });
                match flow_format {
                    Some(Format::Source) => {
                        match action {
                            1 => self.library.settings.increase_code_font(),
                            -1 => self.library.settings.decrease_code_font(),
                            _ => self.library.settings.reset_code_font(),
                        }
                        self.save();
                        cx.notify();
                        return;
                    }
                    Some(format) if format != Format::Markdown => {
                        match action {
                            1 => self.library.settings.increase_font(),
                            -1 => self.library.settings.decrease_font(),
                            _ => self.library.settings.font_size = 19.0,
                        }
                        self.save();
                        cx.notify();
                        return;
                    }
                    _ => {
                        let next_zoom = self
                            .reader
                            .as_ref()
                            .map(|reader| match action {
                                1 => reader.zoom * 1.15,
                                -1 => reader.zoom * 0.85,
                                _ => 1.0,
                            })
                            .unwrap_or(1.0);
                        self.set_reader_zoom(next_zoom, Some(window), cx);
                        return;
                    }
                }
            }
        }

        let fixed_navigation = self.reader.as_ref().and_then(|reader| {
            if !matches!(reader.doc.content, crate::doc::Content::Fixed(_)) {
                return None;
            }
            let count = fixed_page_count(&reader.doc);
            if count == 0 {
                return None;
            }
            let mode = if reader.presentation {
                SpreadMode::Single
            } else {
                reader.spread
            };
            let current = reader.page.min(count - 1);
            let target = match key {
                "pagedown" | "right" => Some(spread_step_page(current, count, mode, true)),
                "space" | " " => Some(spread_step_page(current, count, mode, !mods.shift)),
                "down" | "enter" if reader.presentation => {
                    Some(spread_step_page(current, count, mode, true))
                }
                "pageup" | "left" => Some(spread_step_page(current, count, mode, false)),
                "up" | "backspace" if reader.presentation => {
                    Some(spread_step_page(current, count, mode, false))
                }
                "home" => Some(0),
                "end" => Some(count.saturating_sub(1)),
                _ => None,
            }?;
            (target != current).then_some(target)
        });
        if let Some(target) = fixed_navigation {
            self.jump_to_page(target, cx);
            return;
        }
        if self
            .reader
            .as_ref()
            .is_some_and(|reader| matches!(reader.doc.content, crate::doc::Content::Fixed(_)))
        {
            return;
        }
        let Some(reader) = self.reader.as_mut() else {
            return;
        };

        if matches!(reader.doc.content, crate::doc::Content::Flow(_)) {
            let step = (window.viewport_size().height.as_f32() * 0.8).max(220.0);
            let max = reader.scroll.max_offset().y;
            let offset = reader.scroll.offset();
            let is_source = reader.doc.format == Format::Source;
            match key {
                "pagedown" | "space" | " " => {
                    reader
                        .scroll
                        .set_offset(point(offset.x, (offset.y - px(step)).max(-max)));
                    cx.notify();
                }
                "pageup" => {
                    reader
                        .scroll
                        .set_offset(point(offset.x, (offset.y + px(step)).min(px(0.))));
                    cx.notify();
                }
                "home" => {
                    reader.scroll.set_offset(point(offset.x, px(0.)));
                    cx.notify();
                }
                "end" => {
                    reader
                        .scroll
                        .set_offset(point(offset.x, -reader.scroll.max_offset().y));
                    cx.notify();
                }
                "left" | "right" => {
                    let delta = if key == "right" { 80.0 } else { -80.0 };
                    if is_source {
                        let next_x = reader.source_scroll_x + delta;
                        self.set_source_scroll_x(next_x);
                        cx.notify();
                    } else {
                        let max_x = reader.scroll.max_offset().x;
                        if max_x > px(0.5) {
                            let next_x = (offset.x - px(delta)).clamp(-max_x, px(0.));
                            reader.scroll.set_offset(point(next_x, offset.y));
                            cx.notify();
                        }
                    }
                }
                _ => {}
            }
        }
    }

    pub(crate) fn render_toast(&self) -> impl IntoElement {
        let palette = self.palette();
        let Some(toast) = &self.toast else {
            return div();
        };
        if toast.message.is_empty() {
            return div();
        }
        let (bg, fg) = if toast.error {
            (palette.danger, palette.bg)
        } else {
            (palette.text, palette.bg)
        };
        div()
            .absolute()
            .bottom(px(24.))
            .left(px(0.))
            .right(px(0.))
            .flex()
            .justify_center()
            .px(px(24.))
            .child(
                div()
                    .relative()
                    .max_w(px(580.))
                    .p(px(style::STROKE_STRONG))
                    .children(style::shadow_plate(
                        10.0,
                        style::SHADOW_OFFSET,
                        palette.border_strong,
                    ))
                    .child(
                        div()
                            .px(px(18.))
                            .py(px(11.))
                            .rounded(px(10.0 - style::STROKE_STRONG))
                            .bg(bg)
                            .text_color(fg)
                            .text_size(px(13.))
                            .line_height(px(18.))
                            .child(toast.message.clone()),
                    ),
            )
    }

    pub(crate) fn render_empty_library(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = self.palette();
        div()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .size_full()
            .py(px(64.))
            .text_center()
            .child(
                div()
                    .size(px(72.))
                    .rounded(px(style::RADIUS_CARD))
                    .border(px(style::STROKE_STRONG))
                    .border_color(palette.border_strong)
                    .bg(palette.accent_soft)
                    .flex()
                    .items_center()
                    .justify_center()
                    .mb(px(22.))
                    .child(crate::ui::icon(
                        icons::BOOK_OPEN,
                        36.0,
                        palette.accent_text,
                    )),
            )
            .child(
                div()
                    .text_size(px(24.))
                    .font_family(ui_font())
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(palette.text)
                    .child(tr("Библиотека пока пуста", "Your library is empty")),
            )
            .child(
                div()
                    .mt(px(8.))
                    .max_w(px(430.))
                    .text_size(px(13.5))
                    .line_height(px(20.))
                    .text_color(palette.text_soft)
                    .child(tr(
                        "Добавьте PDF, DjVu, DOCX, PPTX, XLSX, Markdown, TXT или файлы с кодом — Iris приведёт их к удобному виду для чтения.",
                        "Add PDF, DjVu, DOCX, PPTX, XLSX, Markdown, TXT or source files — Iris will shape them for comfortable reading.",
                    )),
            )
            .child(
                div()
                    .mt(px(24.))
                    .flex()
                    .gap(px(10.))
                    .child(action_button(
                        "empty-add",
                        tr("Добавить книги", "Add books"),
                        Some(icons::PLUS),
                        ButtonKind::Primary,
                        &palette,
                        cx.listener(|this, _, _, cx| this.pick_files(cx)),
                    ))
                    .child(action_button(
                        "empty-folder",
                        tr("Добавить папку", "Add folder"),
                        Some(icons::FOLDER_PLUS),
                        ButtonKind::Secondary,
                        &palette,
                        cx.listener(|this, _, _, cx| this.pick_folder(cx)),
                    )),
            )
            .child(
                div()
                    .mt(px(14.))
                    .font_family(crate::theme::MONO)
                    .text_size(px(10.5))
                    .text_color(palette.muted)
                    .child(tr(
                        "…или просто перетащите файлы в окно",
                        "…or drop files anywhere in this window",
                    )),
            )
    }
}

impl IrisApp {
    pub(crate) fn can_toggle_sidebar_with_tab(
        screen: Screen,
        settings_open: bool,
        book_menu_open: bool,
    ) -> bool {
        screen == Screen::Library && !settings_open && !book_menu_open
    }
}

pub(crate) fn folder_display_name(path: &Path) -> String {
    path.file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| path.to_string_lossy().to_string())
}

fn book_matches_query(
    book: &Book,
    query_lower: &str,
    lang: Language,
    haystack: &mut String,
) -> bool {
    if query_lower.is_empty() {
        return true;
    }
    haystack.clear();
    push_lowercase(haystack, &book.title);
    haystack.push(' ');
    push_lowercase(haystack, &book.author);
    haystack.push(' ');
    push_lowercase(haystack, &book.file_name());
    haystack.push(' ');
    push_lowercase(haystack, book.format.label(lang));
    haystack.contains(query_lower)
}

fn sort_book_indices(books: &[Book], indices: &mut [usize], sort: crate::model::SortMode) {
    match sort {
        crate::model::SortMode::Recent => indices.sort_by_key(|index| {
            std::cmp::Reverse(books[*index].opened_at.unwrap_or(books[*index].added_at))
        }),
        crate::model::SortMode::Added => {
            indices.sort_by_key(|index| std::cmp::Reverse(books[*index].added_at))
        }
        crate::model::SortMode::Title => {
            let mut keys = Vec::with_capacity(books.len());
            for book in books {
                let mut key = String::with_capacity(book.title.len());
                push_lowercase(&mut key, &book.title);
                keys.push(key);
            }
            indices.sort_by(|a, b| keys[*a].cmp(&keys[*b]));
        }
        crate::model::SortMode::Author => {
            let mut keys = Vec::with_capacity(books.len());
            for book in books {
                let mut author = String::with_capacity(book.author.len());
                push_lowercase(&mut author, &book.author);
                let mut title = String::with_capacity(book.title.len());
                push_lowercase(&mut title, &book.title);
                keys.push((author, title));
            }
            indices.sort_by(|a, b| keys[*a].cmp(&keys[*b]));
        }
    }
}

fn push_lowercase(dst: &mut String, src: &str) {
    if src.is_ascii() {
        for b in src.bytes() {
            dst.push(b.to_ascii_lowercase() as char);
        }
    } else {
        for ch in src.chars() {
            for lc in ch.to_lowercase() {
                dst.push(lc);
            }
        }
    }
}

pub(crate) fn ordered_page_points(selection: PageSelection) -> (PagePoint, PagePoint) {
    if selection.anchor <= selection.focus {
        (selection.anchor, selection.focus)
    } else {
        (selection.focus, selection.anchor)
    }
}

pub(crate) fn format_page_selection_text(
    pages: &BTreeMap<usize, Vec<crate::doc::PageWord>>,
    start: PagePoint,
    end: PagePoint,
) -> String {
    let mut out = String::new();
    for page in start.page..=end.page {
        let Some(words) = pages.get(&page) else {
            continue;
        };
        if words.is_empty() {
            continue;
        }
        let from = if page == start.page {
            start.word.min(words.len() - 1)
        } else {
            0
        };
        let to = if page == end.page {
            end.word.min(words.len() - 1)
        } else {
            words.len() - 1
        };
        if from > to {
            continue;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        let mut previous_line = None;
        for word in words.iter().take(to + 1).skip(from) {
            if let Some(line) = previous_line {
                if line != word.line {
                    out.push('\n');
                } else {
                    out.push(' ');
                }
            }
            out.push_str(&word.text);
            previous_line = Some(word.line);
        }
    }
    out
}

fn ordered_flow_points(selection: &FlowSelection) -> Option<(FlowPoint, FlowPoint)> {
    let anchor = selection.anchor?;
    let focus = selection.focus?;
    let anchor_order = (anchor.key, anchor.offset);
    let focus_order = (focus.key, focus.offset);
    if anchor_order <= focus_order {
        Some((anchor, focus))
    } else {
        Some((focus, anchor))
    }
}

pub(crate) fn selected_flow_range(
    reader: &ReaderState,
    key: FlowKey,
) -> Option<std::ops::Range<usize>> {
    let (start, end) = ordered_flow_points(&reader.flow_selection)?;
    if key < start.key || key > end.key {
        return None;
    }
    let text_len = flow_block_len(&reader.doc.content, key)?;
    let from = if key == start.key {
        start.offset.min(text_len)
    } else {
        0
    };
    let to = if key == end.key {
        end.offset.min(text_len)
    } else {
        text_len
    };
    (from < to).then_some(from..to)
}

pub fn compute_progress(reader: &ReaderState, spread: SpreadMode) -> (f32, usize) {
    match &reader.doc.content {
        crate::doc::Content::Fixed(_) => {
            let count = fixed_page_count(&reader.doc).max(1);
            let page = reader.page.min(count.saturating_sub(1));
            let (left, right) = spread_pages(spread_of_page(page, spread), count, spread);
            let last_visible = right.or(left).unwrap_or(page);
            let progress = ((last_visible + 1) as f32 / count as f32).clamp(0.0, 1.0);
            (progress, reader.page)
        }
        crate::doc::Content::Sheets(sheets) => {
            let count = sheets.sheets.len().max(1);
            let progress = ((reader.sheet_index + 1) as f32 / count as f32).clamp(0.0, 1.0);
            (progress, reader.sheet_index)
        }
        crate::doc::Content::Flow(flow) => {
            let max = reader.scroll.max_offset().y;
            if max <= px(0.) {
                let progress = if reader.restored {
                    reader.pending_scroll.unwrap_or(0.0).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                return (progress, 0);
            }
            let offset = reader.scroll.offset().y;
            let progress = (-offset / max).clamp(0.0, 1.0);
            let section = reader
                .scroll
                .top_item()
                .min(flow.sections.len().saturating_sub(1));
            (progress, section)
        }
    }
}

fn bookmark_label(reader: &ReaderState) -> (String, usize) {
    match &reader.doc.content {
        crate::doc::Content::Fixed(fixed) => (
            if let Some(slide) = fixed.slides.get(reader.page) {
                slide.title.clone()
            } else {
                format!("{} {}", tr("Страница", "Page"), reader.page + 1)
            },
            reader.page,
        ),
        crate::doc::Content::Sheets(sheets) => (
            sheets
                .sheets
                .get(reader.sheet_index)
                .map(|sheet| format!("{} «{}»", tr("Лист", "Sheet"), sheet.name))
                .unwrap_or_else(|| tr("Лист", "Sheet").to_string()),
            reader.sheet_index,
        ),
        crate::doc::Content::Flow(flow) => {
            let section = reader
                .scroll
                .top_item()
                .min(flow.sections.len().saturating_sub(1));
            let title = flow
                .sections
                .get(section)
                .and_then(|section| section.title.clone())
                .or_else(|| {
                    reader
                        .doc
                        .toc
                        .iter()
                        .find(|item| item.section == section)
                        .map(|item| item.title.clone())
                })
                .unwrap_or_else(|| {
                    format!(
                        "{} {}%",
                        tr("Позиция", "Position"),
                        (compute_progress(reader, SpreadMode::Single).0 * 100.0) as u32
                    )
                });
            (title, section)
        }
    }
}

pub fn fixed_page_count(doc: &Document) -> usize {
    match &doc.content {
        crate::doc::Content::Fixed(fixed) => fixed.page_count,
        _ => 0,
    }
}

pub fn flow_section_count(doc: &Document) -> usize {
    match &doc.content {
        crate::doc::Content::Flow(flow) => flow.sections.len(),
        _ => 0,
    }
}

pub fn fixed_kind(doc: &Document) -> Option<crate::doc::FixedKind> {
    match &doc.content {
        crate::doc::Content::Fixed(fixed) => Some(fixed.kind),
        _ => None,
    }
}

fn field_colors(palette: Palette) -> FieldColors {
    FieldColors {
        text: palette.text,
        placeholder: palette.muted,
        cursor: palette.accent_text,
        selection: palette.selection,
    }
}

impl Render for IrisApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        i18n::set_lang(self.library.settings.language);
        crate::ui::metrics::set_scale(self.library.settings.ui_scale);
        let palette = self.palette();
        let mut root = div()
            .relative()
            .size_full()
            .font_family(ui_font())
            .text_color(palette.text)
            .bg(palette.bg)
            .track_focus(&self.focus_handle)
            .on_drop(cx.listener(Self::on_external_drop));

        let now = cx.background_executor().now();
        if self.screen == Screen::Reader {
            let panel_open = self.reader_panel != ReaderPanel::None
                && self
                    .reader
                    .as_ref()
                    .is_some_and(|reader| !reader.presentation);
            if panel_open {
                self.reader_panel_display = self.reader_panel;
            }
            let (panel_progress, panel_animating) =
                self.reader_panel_anim
                    .step(panel_open, now, cx.reduce_motion());
            if !panel_open && !panel_animating && panel_progress <= 0.001 {
                self.reader_panel_display = ReaderPanel::None;
            }
            if panel_animating {
                window.request_animation_frame();
            }
            self.reader_image_cache
                .update(cx, |cache, _| cache.begin_frame());
            root = root.child(
                gpui::image_cache(self.reader_image_cache.clone())
                    .size_full()
                    .child(crate::ui::reader::render_reader(
                        self,
                        panel_progress,
                        window,
                        cx,
                    )),
            );
        } else {
            self.cover_image_cache
                .update(cx, |cache, _| cache.begin_frame());
            root = root.child(
                gpui::image_cache(self.cover_image_cache.clone())
                    .size_full()
                    .child(crate::ui::library::render_library(self, window, cx)),
            );
        }
        let (settings_progress, settings_animating) =
            self.settings_anim
                .step(self.settings_open, now, cx.reduce_motion());
        if settings_animating {
            window.request_animation_frame();
        }
        if self.settings_open || settings_progress > 0.001 {
            root = root.child(crate::ui::settings::render_settings_modal(
                self,
                settings_progress,
                window,
                cx,
            ));
        } else if self.book_menu.is_some() {
            root = root.child(
                gpui::image_cache(self.cover_image_cache.clone())
                    .absolute()
                    .inset_0()
                    .child(crate::ui::library::render_book_menu(self, cx)),
            );
        }
        root = root.child(self.render_toast());
        root
    }
}

pub fn library_title(nav: NavSection) -> &'static str {
    match nav {
        NavSection::All => tr("Библиотека", "Library"),
        NavSection::Reading => tr("Читаю сейчас", "Currently reading"),
        NavSection::Favorites => tr("Избранное", "Favourites"),
        NavSection::Authors => tr("Авторы", "Authors"),
        NavSection::Formats => tr("Форматы", "Formats"),
        NavSection::Folder => tr("Каталоги", "Folders"),
    }
}

pub fn plural_books(count: usize) -> String {
    i18n::current().count(count, "книга", "книги", "книг", "book", "books")
}

#[derive(Clone, Copy)]
pub(crate) struct ModalSpring {
    config: SpringConfig,
    state: SpringState,
    updated_at: Option<Instant>,
}

impl ModalSpring {
    const CONFIG: SpringConfig = SpringConfig::new(420.0, 40.0, 1.0);
    const EPSILON: f32 = 0.001;

    pub(crate) fn closed() -> Self {
        Self::with_config(Self::CONFIG)
    }

    pub(crate) fn with_config(config: SpringConfig) -> Self {
        Self {
            config,
            state: SpringState {
                position: 0.0,
                velocity: 0.0,
            },
            updated_at: None,
        }
    }

    pub(crate) fn reset_closed(&mut self) {
        self.state = SpringState {
            position: 0.0,
            velocity: 0.0,
        };
        self.updated_at = None;
    }

    pub(crate) fn step(&mut self, open: bool, now: Instant, reduce_motion: bool) -> (f32, bool) {
        let target = if open { 1.0 } else { 0.0 };
        if reduce_motion {
            self.state = SpringState {
                position: target,
                velocity: 0.0,
            };
            self.updated_at = None;
            return (target, false);
        }

        if let Some(prev) = self.updated_at {
            let dt = now.saturating_duration_since(prev).as_secs_f32().min(0.05);
            if dt > 0.0 {
                self.state = self.config.step(self.state, target, dt);
            }
        }

        if self.config.is_settled(self.state, target, Self::EPSILON) {
            self.state = SpringState {
                position: target,
                velocity: 0.0,
            };
            self.updated_at = None;
            (target, false)
        } else {
            self.updated_at = Some(now);
            (self.state.position, true)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modal_spring_opens_closes_and_retargets_smoothly() {
        let t0 = Instant::now();
        let mut spring = ModalSpring::closed();

        // Settled closed state stays idle.
        assert_eq!(spring.step(false, t0, false), (0.0, false));

        // First open frame starts at 0.0 and schedules animation.
        let (p0, active) = spring.step(true, t0, false);
        assert!(active);
        assert_eq!(p0, 0.0);

        // Advances smoothly toward 1.0.
        let mut t = t0;
        let mut p = p0;
        for _ in 0..3 {
            t += Duration::from_millis(16);
            let (next_p, next_active) = spring.step(true, t, false);
            assert!(next_active);
            assert!(next_p > p);
            p = next_p;
        }
        assert!(p < 1.0);

        // Reverses smoothly toward 0.0 when closed mid-animation.
        t += Duration::from_millis(16);
        let (reversing_p, reversing_active) = spring.step(false, t, false);
        assert!(reversing_active);
        assert!(reversing_p > 0.0 && reversing_p < 1.0);

        for _ in 0..40 {
            t += Duration::from_millis(16);
            let (_, active) = spring.step(false, t, false);
            if !active {
                break;
            }
        }
        assert_eq!(spring.step(false, t, false), (0.0, false));
    }

    #[test]
    fn modal_spring_respects_reduce_motion() {
        let t0 = Instant::now();
        let mut spring = ModalSpring::closed();
        assert_eq!(spring.step(true, t0, true), (1.0, false));
        assert_eq!(
            spring.step(false, t0 + Duration::from_millis(16), true),
            (0.0, false)
        );
    }

    #[test]
    fn reader_panel_spring_matches_sidebar_and_resets_cleanly() {
        let t0 = Instant::now();
        let mut spring = ModalSpring::with_config(crate::ui::style::SIDEBAR_SPRING);
        let (p0, active) = spring.step(true, t0, false);
        assert!(active);
        assert_eq!(p0, 0.0);

        let (p1, active) = spring.step(true, t0 + Duration::from_millis(16), false);
        assert!(active);
        assert!(p1 > 0.0 && p1 < 1.0);

        spring.reset_closed();
        assert_eq!(
            spring.step(false, t0 + Duration::from_millis(32), false),
            (0.0, false)
        );
    }

    #[test]
    fn hidpi_page_cache_lru_and_clip_scale_cleanly() {
        assert_eq!(MAX_READER_ZOOM, 5.0);
        let fixed_pdf = crate::doc::FixedDoc {
            kind: crate::doc::FixedKind::Pdf,
            page_count: 10,
            aspect: 1.414,
            page_metrics: Vec::new(),
            slides: Vec::new(),
            source: None,
            pdf_session: None,
        };
        let vp = gpui::size(gpui::px(1200.0), gpui::px(900.0));
        let (w1, _) = IrisApp::page_render_dimensions(
            &fixed_pdf,
            1.0,
            1.0,
            vp,
            false,
            false,
            SpreadMode::Single,
        );
        let (w2, _) = IrisApp::page_render_dimensions(
            &fixed_pdf,
            1.0,
            2.0,
            vp,
            false,
            false,
            SpreadMode::Single,
        );
        assert!(
            w2 >= w1,
            "HiDPI scale factor 2.0 must not reduce target px ({w2} >= {w1})"
        );
        let (w1_zoom, _) = IrisApp::page_render_dimensions(
            &fixed_pdf,
            3.0,
            1.0,
            vp,
            false,
            false,
            SpreadMode::Single,
        );
        let (w2_zoom, _) = IrisApp::page_render_dimensions(
            &fixed_pdf,
            3.0,
            2.0,
            vp,
            false,
            false,
            SpreadMode::Single,
        );
        assert!(
            w2_zoom > w1_zoom,
            "HiDPI scale factor 2.0 must raise zoomed target px ({w2_zoom} > {w1_zoom})"
        );

        // In 50%..200%, 1080p & 1200x900 viewports must get exact 2x integer supersampling,
        // and target dimensions must never round down below physical display pixels across 50%..500%.
        let vp_1080 = gpui::size(gpui::px(1920.0), gpui::px(1080.0));
        for zoom_pct in (50..=200).step_by(25) {
            let zoom = zoom_pct as f32 / 100.0;
            let (_, _, disp_w, disp_h) =
                IrisApp::page_layout(&fixed_pdf, zoom, 1.0, vp_1080, false, SpreadMode::Single);
            let (rw, rh) = IrisApp::page_render_dimensions(
                &fixed_pdf,
                zoom,
                1.0,
                vp_1080,
                false,
                false,
                SpreadMode::Single,
            );
            assert_eq!(
                (rw, rh),
                (disp_w.round() as u32 * 2, disp_h.round() as u32 * 2),
                "zoom {zoom_pct}% on 1080p must use exact 2x supersampling"
            );
        }
        // Presentation mode uses full viewport height/width without header/footer/padding.
        let (pres_avail_w, pres_avail_h, _, pres_disp_h) =
            IrisApp::page_layout(&fixed_pdf, 1.0, 1.0, vp_1080, true, SpreadMode::Single);
        assert_eq!(pres_avail_w, 1920.0);
        assert_eq!(pres_avail_h, 1080.0);
        assert_eq!(pres_disp_h, 1080.0);
        let (_, _, pres_frame_w, pres_frame_h) = IrisApp::page_spread_frame_size(
            &fixed_pdf,
            1.0,
            1.0,
            vp_1080,
            true,
            SpreadMode::Single,
        );
        assert!(pres_frame_w <= 1920.0 && pres_frame_h <= 1080.0);

        for zoom_pct in (50..=500).step_by(25) {
            let zoom = zoom_pct as f32 / 100.0;
            let (_, _, disp_w, _) =
                IrisApp::page_layout(&fixed_pdf, zoom, 1.0, vp, false, SpreadMode::Single);
            let (target, _) = IrisApp::page_render_dimensions(
                &fixed_pdf,
                zoom,
                1.0,
                vp,
                false,
                false,
                SpreadMode::Single,
            );
            assert!(
                target >= disp_w.round() as u32,
                "zoom {zoom_pct}%: target {target} < display {disp_w}"
            );
        }

        // Centered frame snapping avoids 0.5px centering offsets and phantom 1px scrollbars.
        let frame_even = IrisApp::snap_centered_frame_dim(1280.0, 635.0, 599.0, 1.0);
        assert!(frame_even <= 1280.0);
        assert_eq!(((frame_even - 599.0).round() as i32) % 2, 0);

        let mut cache = PageCache::new();
        for page in 0..(L1_PAGE_CACHE_CAPACITY + 3) {
            let img = crate::doc::pdfium::bgra_bytes_to_render_image(2, 2, vec![255; 16]).unwrap();
            cache.insert_l1(
                PageKey {
                    page,
                    width_px: 640,
                    height_px: 905,
                    clip: None,
                },
                img,
            );
        }
        assert_eq!(cache.l1.len(), L1_PAGE_CACHE_CAPACITY);
        assert_eq!(cache.pending_gpu_drops.len(), 3);

        // Inserting a sharper unclipped resolution for a page drops its obsolete width.
        let sharper = crate::doc::pdfium::bgra_bytes_to_render_image(4, 4, vec![255; 64]).unwrap();
        let sharp_key = PageKey {
            page: L1_PAGE_CACHE_CAPACITY + 2,
            width_px: 1280,
            height_px: 1810,
            clip: None,
        };
        cache.insert_l1(sharp_key, sharper);
        assert_eq!(cache.pending_gpu_drops.len(), 4);
        let (_, clip) = cache
            .resolve_for_paint(PageKey {
                page: L1_PAGE_CACHE_CAPACITY + 2,
                width_px: 1200,
                height_px: 1697,
                clip: None,
            })
            .expect("page should resolve");
        assert!(clip.is_none());

        cache.clear_all();
        assert_eq!(cache.pending_gpu_drops.len(), L1_PAGE_CACHE_CAPACITY + 4);
    }

    #[test]
    fn continuous_zoom_preserves_pad_y_and_anchor_center() {
        let pad_y = 18.0;
        let scroll_h = 900.0;
        let old_step = 1000.0;
        // Identity zoom at page 0 (offset == pad_y) must not jump upward by pad_y.
        let y_top = IrisApp::continuous_zoom_scroll_y(
            pad_y, scroll_h, pad_y, old_step, old_step, 5000.0, 1.0,
        );
        assert!(
            (y_top - pad_y).abs() < 0.01,
            "expected {pad_y}, got {y_top}"
        );

        // Zooming 2x while centered in page 5 must keep the same page-space center.
        let old_y = pad_y + 5.0 * old_step;
        let new_step = 2000.0;
        let new_y = IrisApp::continuous_zoom_scroll_y(
            old_y, scroll_h, pad_y, old_step, new_step, 20000.0, 1.0,
        );
        let old_center = old_y + scroll_h * 0.5 - pad_y;
        let new_center = new_y + scroll_h * 0.5 - pad_y;
        assert!(
            (new_center - old_center * (new_step / old_step)).abs() <= 1.0,
            "center drifted: old={old_center} new={new_center}"
        );
    }

    #[test]
    fn zoom_scroll_axis_uses_computed_old_frame_not_stale_max_offset() {
        // Simulates zooming in rapidly from 1.1x -> 1.3x anchored near the bottom.
        let scroll_dim = 800.0;
        let old_frame = 1000.0;
        let new_frame = 1400.0;
        let old_offset = 180.0; // near bottom of 1000px frame (max=200)
        let new_offset =
            IrisApp::zoom_scroll_axis(old_offset, scroll_dim, old_frame, new_frame, 1.0);
        let expected_center = (old_offset + scroll_dim * 0.5) * (new_frame / old_frame);
        assert!(
            ((new_offset + scroll_dim * 0.5) - expected_center).abs() <= 1.0,
            "expected anchored offset near bottom, got {new_offset}"
        );
        // Transitioning from fitting inside viewport (old_frame <= scroll_dim) centers the frame.
        let centered = IrisApp::zoom_scroll_axis(0.0, scroll_dim, scroll_dim, new_frame, 1.0);
        assert!((centered - (new_frame - scroll_dim) * 0.5).abs() <= 1.0);
    }

    #[test]
    fn continuous_scroll_offset_stays_in_virtualized_window_after_resize() {
        let fixed = crate::doc::FixedDoc {
            kind: crate::doc::FixedKind::Pdf,
            page_count: 30,
            aspect: 1.414,
            page_metrics: Vec::new(),
            source: None,
            pdf_session: None,
            slides: Vec::new(),
        };
        let fs_vp = gpui::size(gpui::px(1920.0), gpui::px(1080.0));
        let win_vp = gpui::size(gpui::px(1200.0), gpui::px(760.0));
        let (_, _, _, fs_h) =
            IrisApp::page_layout(&fixed, 1.0, 1.0, fs_vp, false, SpreadMode::Single);
        let (_, _, _, win_h) =
            IrisApp::page_layout(&fixed, 1.0, 1.0, win_vp, false, SpreadMode::Single);
        let (pad_y, gap_y) = IrisApp::continuous_spacing(1.0);
        let page = 12usize;

        // Using the stale fullscreen offset after shrinking to windowed size lands past window_end.
        let stale_y = -IrisApp::continuous_page_scroll_y(page, fs_h, pad_y, gap_y);
        let win_window_end = (page + 3).min(fixed.page_count);
        let win_window_bottom = win_window_end as f32 * (win_h + gap_y);
        assert!(stale_y > win_window_bottom);

        // Recomputing with the settled windowed metrics places page inside [window_start..window_end].
        let aligned_y = -IrisApp::continuous_page_scroll_y(page, win_h, pad_y, gap_y);
        let step = (win_h + gap_y).max(1.0);
        let landing_page = ((aligned_y - pad_y).max(0.0) / step).floor() as usize;
        assert_eq!(landing_page, page);
    }

    #[test]
    fn page_word_at_handles_exact_spaces_and_drag_beyond_bounds() {
        let words = vec![
            crate::doc::PageWord {
                text: "Hello".into(),
                rect: crate::doc::PageRect {
                    x: 0.10,
                    y: 0.20,
                    w: 0.08,
                    h: 0.03,
                },
                line: 1,
                paragraph: 1,
            },
            crate::doc::PageWord {
                text: "world".into(),
                rect: crate::doc::PageRect {
                    x: 0.20,
                    y: 0.20,
                    w: 0.08,
                    h: 0.03,
                },
                line: 1,
                paragraph: 1,
            },
            crate::doc::PageWord {
                text: "Next".into(),
                rect: crate::doc::PageRect {
                    x: 0.10,
                    y: 0.30,
                    w: 0.07,
                    h: 0.03,
                },
                line: 2,
                paragraph: 1,
            },
        ];
        let bounds = gpui::Bounds::new(
            point(gpui::px(100.), gpui::px(50.)),
            gpui::size(gpui::px(1000.), gpui::px(1000.)),
        );

        // Exact hit inside second word.
        assert_eq!(
            IrisApp::page_word_at(&words, point(gpui::px(330.), gpui::px(265.)), bounds, false),
            Some(1)
        );
        // Click in the small space between "Hello" and "world" snaps to nearest word.
        assert!(
            IrisApp::page_word_at(&words, point(gpui::px(290.), gpui::px(265.)), bounds, false)
                .is_some()
        );
        // Click far out in empty margin does not start selection.
        assert_eq!(
            IrisApp::page_word_at(&words, point(gpui::px(900.), gpui::px(900.)), bounds, false),
            None
        );
        // Dragging past the right margin of line 1 snaps to the last word on line 1 ("world").
        assert_eq!(
            IrisApp::page_word_at(&words, point(gpui::px(1150.), gpui::px(265.)), bounds, true),
            Some(1)
        );
        // Dragging down onto line 2 snaps to "Next".
        assert_eq!(
            IrisApp::page_word_at(&words, point(gpui::px(500.), gpui::px(365.)), bounds, true),
            Some(2)
        );
    }

    #[test]
    fn flow_block_lookup_and_copy_work_without_materialized_map() {
        let slides_content = crate::doc::Content::Fixed(crate::doc::FixedDoc {
            kind: crate::doc::FixedKind::Slides,
            page_count: 2,
            aspect: 16.0 / 9.0,
            page_metrics: Vec::new(),
            slides: vec![
                crate::doc::Slide {
                    title: "First Slide".into(),
                    subtitle: Some("Intro".into()),
                    lines: vec!["Point A".into(), "Point B".into()],
                },
                crate::doc::Slide {
                    title: "Second Slide".into(),
                    subtitle: None,
                    lines: vec!["Details".into()],
                },
            ],
            source: None,
            pdf_session: None,
        });
        assert_eq!(
            flow_block_len(
                &slides_content,
                FlowKey {
                    section: 0,
                    block: 0,
                    sub: 0
                }
            ),
            Some("First Slide".len())
        );
        assert_eq!(
            flow_block_len(
                &slides_content,
                FlowKey {
                    section: 0,
                    block: 1,
                    sub: 0
                }
            ),
            Some("Intro".len())
        );
        assert_eq!(
            flow_block_len(
                &slides_content,
                FlowKey {
                    section: 0,
                    block: 3,
                    sub: 0
                }
            ),
            Some("Point B".len())
        );
        assert_eq!(
            flow_block_len(
                &slides_content,
                FlowKey {
                    section: 1,
                    block: 2,
                    sub: 0
                }
            ),
            Some("Details".len())
        );
        let (first, last, last_len) = flow_selection_bounds(&slides_content, Some(0)).unwrap();
        assert_eq!(
            first,
            FlowKey {
                section: 0,
                block: 0,
                sub: 0
            }
        );
        assert_eq!(
            last,
            FlowKey {
                section: 0,
                block: 3,
                sub: 0
            }
        );
        assert_eq!(last_len, "Point B".len());
        let copied = copy_flow_range_text(
            &slides_content,
            FlowPoint {
                key: FlowKey {
                    section: 0,
                    block: 1,
                    sub: 0,
                },
                offset: 2,
            },
            FlowPoint {
                key: FlowKey {
                    section: 1,
                    block: 0,
                    sub: 0,
                },
                offset: 6,
            },
        );
        assert_eq!(copied, "tro\nPoint A\nPoint B\nSecond");

        let flow_content = crate::doc::Content::Flow(crate::doc::FlowDoc {
            sections: vec![crate::doc::Section {
                title: Some("S".into()),
                level: 1,
                blocks: vec![
                    crate::doc::Block::Heading {
                        level: 1,
                        spans: vec![crate::doc::Span::text("Head")],
                    },
                    crate::doc::Block::Table {
                        header: vec!["Col1".into(), "Col2".into()],
                        rows: vec![vec!["Val1".into(), "Val2".into()]],
                    },
                ],
            }],
            toc: Vec::new(),
        });
        assert_eq!(
            flow_block_len(
                &flow_content,
                FlowKey {
                    section: 0,
                    block: 1,
                    sub: 1 + MAX_FLOW_TABLE_COLUMNS + 1
                }
            ),
            Some(4)
        );
        let (f_first, f_last, f_len) = flow_selection_bounds(&flow_content, None).unwrap();
        assert_eq!(
            f_first,
            FlowKey {
                section: 0,
                block: 0,
                sub: 0
            }
        );
        assert_eq!(
            f_last,
            FlowKey {
                section: 0,
                block: 1,
                sub: 1 + MAX_FLOW_TABLE_COLUMNS + 1
            }
        );
        assert_eq!(f_len, 4);
    }

    #[test]
    fn l1_cache_protects_visible_pages_from_eviction() {
        let mut cache = PageCache::new();
        let make_page = |page: usize| {
            let img = crate::doc::pdfium::bgra_bytes_to_render_image(
                1000,
                1400,
                vec![0u8; 1000 * 1400 * 4],
            )
            .unwrap();
            (
                PageKey {
                    page,
                    width_px: 1000,
                    height_px: 1400,
                    clip: None,
                },
                img,
            )
        };
        let (k0, i0) = make_page(0);
        let protected: HashSet<usize> = [0].into_iter().collect();
        cache.insert_l1_protected(k0, i0, &protected);
        for p in 1..15usize {
            let (k, i) = make_page(p);
            cache.insert_l1_protected(k, i, &protected);
        }
        assert!(
            cache.l1.contains(&k0),
            "visible sharp page must stay resident"
        );
        assert!(cache.l1_bytes <= L1_PAGE_CACHE_MAX_BYTES);
    }

    #[test]
    fn page_cache_enforces_byte_budget_keeping_min_entries() {
        let mut cache = PageCache::new();
        // ~23 MB per 2400x2400 image -> 2 images = 46 MB > 40 MB budget,
        // L1_PAGE_CACHE_MIN_ENTRIES = 2 keeps 2 entries; 4 inserts evict 2 LRU entries.
        for page in 0..4usize {
            let img = crate::doc::pdfium::bgra_bytes_to_render_image(
                2400,
                2400,
                vec![0u8; 2400 * 2400 * 4],
            )
            .unwrap();
            cache.insert_l1(
                PageKey {
                    page,
                    width_px: 2400,
                    height_px: 2400,
                    clip: None,
                },
                img,
            );
        }
        assert_eq!(cache.l1.len(), L1_PAGE_CACHE_MIN_ENTRIES);
        assert_eq!(cache.pending_gpu_drops.len(), 2);
        assert!(cache.l1.contains(&PageKey {
            page: 3,
            width_px: 2400,
            height_px: 2400,
            clip: None,
        }));
    }

    #[test]
    fn spread_pairs_and_navigation_follow_alignment() {
        assert_eq!(spread_count(0, SpreadMode::EvenOdd), 0);
        assert_eq!(spread_count(4, SpreadMode::EvenOdd), 3);
        assert_eq!(spread_pages(0, 4, SpreadMode::EvenOdd), (None, Some(0)));
        assert_eq!(spread_pages(1, 4, SpreadMode::EvenOdd), (Some(1), Some(2)));
        assert_eq!(spread_pages(2, 4, SpreadMode::EvenOdd), (Some(3), None));
        assert_eq!(spread_pages(0, 1, SpreadMode::EvenOdd), (None, Some(0)));
        assert_eq!(spread_pages(1, 2, SpreadMode::OddEven), (None, None));

        assert_eq!(spread_count(4, SpreadMode::OddEven), 2);
        assert_eq!(spread_pages(0, 4, SpreadMode::OddEven), (Some(0), Some(1)));
        assert_eq!(spread_pages(1, 4, SpreadMode::OddEven), (Some(2), Some(3)));
        assert_eq!(spread_of_page(2, SpreadMode::EvenOdd), 1);
        assert_eq!(spread_of_page(2, SpreadMode::OddEven), 1);

        assert_eq!(spread_step_page(0, 4, SpreadMode::EvenOdd, true), 1);
        assert_eq!(spread_step_page(1, 4, SpreadMode::EvenOdd, true), 3);
        assert_eq!(spread_step_page(2, 4, SpreadMode::EvenOdd, true), 3);
        assert_eq!(spread_step_page(3, 4, SpreadMode::EvenOdd, true), 3);
        assert_eq!(spread_step_page(3, 4, SpreadMode::EvenOdd, false), 1);
        assert_eq!(spread_step_page(0, 4, SpreadMode::EvenOdd, false), 0);
        assert_eq!(spread_step_page(0, 4, SpreadMode::OddEven, true), 2);
        assert_eq!(spread_step_page(1, 4, SpreadMode::OddEven, true), 2);
        assert_eq!(spread_step_page(2, 4, SpreadMode::OddEven, false), 0);
        assert_eq!(spread_step_page(0, 4, SpreadMode::Single, true), 1);
        assert_eq!(spread_step_page(0, 4, SpreadMode::Single, false), 0);
    }

    #[test]
    fn two_page_layout_halves_page_width_and_fits_spread_in_viewport() {
        let fixed = crate::doc::FixedDoc {
            kind: crate::doc::FixedKind::Pdf,
            page_count: 6,
            aspect: 1.414,
            page_metrics: Vec::new(),
            source: None,
            pdf_session: None,
            slides: Vec::new(),
        };
        let vp = gpui::size(gpui::px(1200.0), gpui::px(1400.0));
        let (_, _, single_w, single_h) =
            IrisApp::page_layout(&fixed, 1.0, 1.0, vp, false, SpreadMode::Single);
        let (_, _, spread_page_w, spread_page_h) =
            IrisApp::page_layout(&fixed, 1.0, 1.0, vp, false, SpreadMode::EvenOdd);
        assert!(spread_page_w < single_w);
        assert!(spread_page_h < single_h);
        let (_, _, frame_w, frame_h) =
            IrisApp::page_spread_frame_size(&fixed, 1.0, 1.0, vp, false, SpreadMode::EvenOdd);
        assert!(frame_w <= vp.width.as_f32());
        assert!(frame_h <= vp.height.as_f32());
        assert!(frame_w > spread_page_w);
    }
    #[test]
    fn two_page_renders_physical_pixels_and_uses_spread_cache_limits() {
        let fixed = crate::doc::FixedDoc {
            kind: crate::doc::FixedKind::Pdf,
            page_count: 8,
            aspect: 1.414,
            page_metrics: Vec::new(),
            source: None,
            pdf_session: None,
            slides: Vec::new(),
        };
        let vp = gpui::size(gpui::px(1200.0), gpui::px(900.0));
        let (_, _, single_w, single_h) =
            IrisApp::page_layout(&fixed, 1.0, 1.0, vp, false, SpreadMode::Single);
        let (single_w_px, single_h_px) =
            IrisApp::page_render_dimensions(&fixed, 1.0, 1.0, vp, false, false, SpreadMode::Single);
        assert_eq!(
            (single_w_px, single_h_px),
            (single_w.round() as u32 * 2, single_h.round() as u32 * 2),
            "single-page supersampling must stay unchanged"
        );

        let (_, _, spread_w, spread_h) =
            IrisApp::page_layout(&fixed, 1.0, 1.0, vp, false, SpreadMode::EvenOdd);
        let (spread_w_px, spread_h_px) = IrisApp::page_render_dimensions(
            &fixed,
            1.0,
            1.0,
            vp,
            false,
            false,
            SpreadMode::EvenOdd,
        );
        assert_eq!(
            (spread_w_px, spread_h_px),
            (spread_w.round() as u32, spread_h.round() as u32),
            "two-page mode must render at exact physical resolution for fast spread loads"
        );

        let mut cache = PageCache::new();
        cache.set_two_page(true);
        assert_eq!(cache.l1.cap().get(), TWO_PAGE_L1_PAGE_CACHE_CAPACITY);
        assert_eq!(cache.l1_max_bytes(), TWO_PAGE_L1_PAGE_CACHE_MAX_BYTES);
        for page in 0..TWO_PAGE_L1_PAGE_CACHE_CAPACITY {
            let img = crate::doc::pdfium::bgra_bytes_to_render_image(2, 2, vec![255; 16]).unwrap();
            cache.insert_l1(
                PageKey {
                    page,
                    width_px: 640,
                    height_px: 905,
                    clip: None,
                },
                img,
            );
        }
        assert_eq!(cache.l1.len(), TWO_PAGE_L1_PAGE_CACHE_CAPACITY);
        cache.set_two_page(false);
        assert_eq!(cache.l1.cap().get(), L1_PAGE_CACHE_CAPACITY);
        assert_eq!(cache.l1.len(), L1_PAGE_CACHE_CAPACITY);
        assert_eq!(
            cache.pending_gpu_drops.len(),
            TWO_PAGE_L1_PAGE_CACHE_CAPACITY - L1_PAGE_CACHE_CAPACITY
        );
    }

    #[test]
    fn prefetch_window_covers_two_page_neighbor_spreads() {
        assert!(page_within_prefetch_window(4, 0, SpreadMode::EvenOdd));
        assert!(!page_within_prefetch_window(6, 0, SpreadMode::EvenOdd));
        assert!(page_within_prefetch_window(5, 1, SpreadMode::OddEven));
        assert!(page_within_prefetch_window(3, 0, SpreadMode::Single));
        assert!(!page_within_prefetch_window(4, 0, SpreadMode::Single));
    }

    #[test]
    fn continuous_visible_window_scales_with_zoom_and_bounds_gpu_pages() {
        // 100% zoom (page_h = 842, gap = 16, viewport = 878): [current - 1 ..= current + 2].
        assert_eq!(
            IrisApp::continuous_visible_window(10, 100, 878.0, 842.0, 16.0),
            (9, 13)
        );
        // 160% zoom (page_h = 1347, step > viewport): only 3 pages [current - 1 ..= current + 1].
        assert_eq!(
            IrisApp::continuous_visible_window(10, 100, 878.0, 1347.0, 16.0),
            (9, 12)
        );
        // 50% zoom (page_h = 421): covers 3 visible pages + 1 buffer each side.
        assert_eq!(
            IrisApp::continuous_visible_window(0, 100, 878.0, 421.0, 16.0),
            (0, 4)
        );
    }

    #[test]
    fn flow_visible_window_includes_viewport_and_overscan() {
        let heights = vec![500.0; 50];
        assert_eq!(flow_visible_window(&heights, 0.0, 800.0), (0, 3));
        assert_eq!(flow_visible_window(&heights, 5000.0, 800.0), (8, 13));
        assert_eq!(flow_visible_window(&[], 0.0, 800.0), (0, 0));
    }

    #[test]
    fn ordered_page_points_sorts_forward_and_backward_selections() {
        let a = PagePoint { page: 1, word: 4 };
        let b = PagePoint { page: 3, word: 2 };
        assert_eq!(
            ordered_page_points(PageSelection {
                anchor: a,
                focus: b
            }),
            (a, b)
        );
        assert_eq!(
            ordered_page_points(PageSelection {
                anchor: b,
                focus: a
            }),
            (a, b)
        );
        let same_page_a = PagePoint { page: 2, word: 9 };
        let same_page_b = PagePoint { page: 2, word: 1 };
        assert_eq!(
            ordered_page_points(PageSelection {
                anchor: same_page_a,
                focus: same_page_b
            }),
            (same_page_b, same_page_a)
        );
    }

    #[test]
    fn format_page_selection_text_spans_multiple_pages_and_skips_empty_pages() {
        let word = |text: &str, line: u32| crate::doc::PageWord {
            text: text.into(),
            rect: crate::doc::PageRect {
                x: 0.1,
                y: 0.1,
                w: 0.1,
                h: 0.03,
            },
            line,
            paragraph: 1,
        };
        let mut pages = BTreeMap::new();
        pages.insert(0, vec![word("Skip", 1), word("Alpha", 1), word("Beta", 2)]);
        pages.insert(1, Vec::new());
        pages.insert(2, vec![word("Gamma", 1), word("Delta", 1), word("Tail", 2)]);

        let text = format_page_selection_text(
            &pages,
            PagePoint { page: 0, word: 1 },
            PagePoint { page: 2, word: 1 },
        );
        assert_eq!(text, "Alpha\nBeta\nGamma Delta");

        let all = format_page_selection_text(
            &pages,
            PagePoint { page: 0, word: 0 },
            PagePoint {
                page: 2,
                word: usize::MAX,
            },
        );
        assert_eq!(all, "Skip Alpha\nBeta\nGamma Delta\nTail");
    }

    #[test]
    fn filtered_indices_and_push_lowercase_handle_large_libraries() {
        let mut lower = String::new();
        push_lowercase(&mut lower, "Война и Мир (PDF) №1");
        assert_eq!(lower, "война и мир (pdf) №1");

        let mut books = Vec::with_capacity(5000);
        for i in 0..5000 {
            let mut book = crate::model::Book::new(&PathBuf::from(format!("/tmp/book_{i}.pdf")));
            book.id = i as u64 + 1;
            book.title = format!("Document {:04}", 5000 - i);
            book.author = format!("Author {}", i % 150);
            book.added_at = i as i64;
            books.push(book);
        }
        let mut known: HashSet<PathBuf> = books.iter().map(|b| b.path.clone()).collect();
        assert_eq!(known.len(), 5000);
        assert!(!known.insert(PathBuf::from("/tmp/book_42.pdf")));
    }

    #[test]
    fn toc_tree_meta_collapse_and_active_resolution() {
        use crate::doc::TocItem;

        let toc = vec![
            TocItem {
                title: "Part I".into(),
                level: 1,
                section: 0,
            },
            TocItem {
                title: "Ch 1".into(),
                level: 2,
                section: 0,
            },
            TocItem {
                title: "Sec 1.1".into(),
                level: 4,
                section: 2,
            },
            TocItem {
                title: "Ch 2".into(),
                level: 2,
                section: 5,
            },
            TocItem {
                title: "Part II".into(),
                level: 1,
                section: 8,
            },
        ];
        let meta = compute_toc_meta(&toc);
        assert_eq!(
            meta,
            vec![
                TocEntryMeta {
                    depth: 0,
                    parent: None,
                    has_children: true
                },
                TocEntryMeta {
                    depth: 1,
                    parent: Some(0),
                    has_children: true
                },
                TocEntryMeta {
                    depth: 2,
                    parent: Some(1),
                    has_children: false
                },
                TocEntryMeta {
                    depth: 1,
                    parent: Some(0),
                    has_children: false
                },
                TocEntryMeta {
                    depth: 0,
                    parent: None,
                    has_children: false
                },
            ]
        );

        let mut collapsed = HashSet::new();
        assert_eq!(visible_toc_indices(&meta, &collapsed), vec![0, 1, 2, 3, 4]);
        collapsed.insert(1);
        assert_eq!(visible_toc_indices(&meta, &collapsed), vec![0, 1, 3, 4]);
        collapsed.insert(0);
        assert_eq!(visible_toc_indices(&meta, &collapsed), vec![0, 4]);

        assert_eq!(active_toc_index(&toc, 0, None), Some(0));
        assert_eq!(active_toc_index(&toc, 0, Some(1)), Some(1));
        assert_eq!(active_toc_index(&toc, 1, None), Some(1));
        assert_eq!(active_toc_index(&toc, 3, None), Some(2));
        assert_eq!(active_toc_index(&toc, 9, None), Some(4));
        assert_eq!(toc_ancestors(&meta, Some(2)), HashSet::from([0, 1]));
    }

    #[test]
    fn clear_document_disk_cache_removes_pages_and_media_preserving_covers_and_other_books() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "iris-doc-cache-test-{}-{}",
            std::process::id(),
            nanos
        ));
        let closed_book = PathBuf::from("/tmp/closed_doc.pdf");
        let office_source = PathBuf::from("/tmp/closed_doc_converted.pdf");
        let other_book = PathBuf::from("/tmp/other_doc.pdf");

        let closed_id = format!("{:016x}", crate::model::stable_id(&closed_book));
        let office_id = format!("{:016x}", crate::model::stable_id(&office_source));
        let other_id = format!("{:016x}", crate::model::stable_id(&other_book));

        let closed_pages = root.join("cache/pages").join(&closed_id);
        let closed_media = root.join("cache/media").join(&closed_id);
        let office_pages = root.join("cache/pages").join(&office_id);
        let other_pages = root.join("cache/pages").join(&other_id);
        let cover_file = root
            .join("cache/covers")
            .join(format!("pdf-{closed_id}.png"));

        std::fs::create_dir_all(&closed_pages).unwrap();
        std::fs::create_dir_all(&closed_media).unwrap();
        std::fs::create_dir_all(&office_pages).unwrap();
        std::fs::create_dir_all(&other_pages).unwrap();
        std::fs::create_dir_all(cover_file.parent().unwrap()).unwrap();

        std::fs::write(closed_pages.join("pdf-00001-150.png"), b"page").unwrap();
        std::fs::write(closed_media.join("img.png"), b"media").unwrap();
        std::fs::write(office_pages.join("pdf-00001-150.png"), b"office-page").unwrap();
        std::fs::write(other_pages.join("pdf-00001-150.png"), b"other-page").unwrap();
        std::fs::write(&cover_file, b"cover").unwrap();

        IrisApp::clear_document_disk_cache_at(&root, &[closed_book, office_source]);

        assert!(!closed_pages.exists());
        assert!(!closed_media.exists());
        assert!(!office_pages.exists());
        assert!(other_pages.join("pdf-00001-150.png").exists());
        assert!(cover_file.exists());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn tab_sidebar_toggle_only_applies_on_library_screen_without_modals() {
        assert!(IrisApp::can_toggle_sidebar_with_tab(
            Screen::Library,
            false,
            false
        ));
        assert!(!IrisApp::can_toggle_sidebar_with_tab(
            Screen::Reader,
            false,
            false
        ));
        assert!(!IrisApp::can_toggle_sidebar_with_tab(
            Screen::Library,
            true,
            false
        ));
        assert!(!IrisApp::can_toggle_sidebar_with_tab(
            Screen::Library,
            false,
            true
        ));
    }

    #[test]
    fn compute_folder_listing_separates_direct_books_and_nested_subdirectories() {
        let mut root_book = Book::new(&PathBuf::from("/tmp/lib/Root.pdf"));
        root_book.title = "Root Book".into();
        let mut lec1 = Book::new(&PathBuf::from("/tmp/lib/Lectures/Week1.pdf"));
        lec1.title = "Week 1".into();
        let mut lec_nested = Book::new(&PathBuf::from("/tmp/lib/Lectures/Extra/Slides.pdf"));
        lec_nested.title = "Slides".into();
        let mut archive = Book::new(&PathBuf::from("/tmp/lib/Archive/Old.pdf"));
        archive.title = "Old Notes".into();
        let outside = Book::new(&PathBuf::from("/tmp/elsewhere/Other.pdf"));

        let books = vec![root_book, lec1, lec_nested, archive, outside];

        let root_view = IrisApp::compute_folder_listing(
            &books,
            Path::new("/tmp/lib"),
            None,
            None,
            crate::model::SortMode::Title,
            Language::En,
            "",
        );
        assert_eq!(root_view.books.as_slice(), &[0]);
        assert_eq!(root_view.subdirs.len(), 2);
        assert_eq!(root_view.subdirs[0].name, "Archive");
        assert_eq!(root_view.subdirs[0].book_count, 1);
        assert_eq!(root_view.subdirs[0].subfolder_count, 0);
        assert_eq!(root_view.subdirs[1].name, "Lectures");
        assert_eq!(root_view.subdirs[1].book_count, 2);
        assert_eq!(root_view.subdirs[1].subfolder_count, 1);

        let lec_view = IrisApp::compute_folder_listing(
            &books,
            Path::new("/tmp/lib/Lectures"),
            None,
            None,
            crate::model::SortMode::Title,
            Language::En,
            "",
        );
        assert_eq!(lec_view.books.as_slice(), &[1]);
        assert_eq!(lec_view.subdirs.len(), 1);
        assert_eq!(lec_view.subdirs[0].name, "Extra");
        assert_eq!(lec_view.subdirs[0].book_count, 1);

        // Searching inside parent directory matches recursive books and matching subdir names.
        let search_view = IrisApp::compute_folder_listing(
            &books,
            Path::new("/tmp/lib"),
            None,
            None,
            crate::model::SortMode::Title,
            Language::En,
            "slides",
        );
        assert_eq!(search_view.books.as_slice(), &[2]);
        assert!(search_view.subdirs.is_empty());
    }

    #[test]
    fn flow_column_width_scales_markdown_and_uses_93_percent_for_source() {
        let mut settings = crate::model::ReaderSettings::default();
        let viewport = 1400.0;

        // Markdown uses a wider base column and scales the entire document width proportionally.
        let md_100 = flow_column_width(&settings, Format::Markdown, 1.0, viewport);
        let md_150 = flow_column_width(&settings, Format::Markdown, 1.5, viewport);
        let md_075 = flow_column_width(&settings, Format::Markdown, 0.75, viewport);
        assert!(md_100 > 1000.0);
        assert!((md_100 - viewport * 0.82).abs() < 0.01);
        assert!((md_150 - md_100 * 1.5).abs() < 0.01);
        assert!((md_075 - md_100 * 0.75).abs() < 0.01);

        // Source code always uses 93% of viewport width regardless of zoom/text_width.
        let src_w = flow_column_width(&settings, Format::Source, 1.0, viewport);
        assert!((src_w - viewport * 0.93).abs() < 0.01);
        let src_w_small = flow_column_width(&settings, Format::Source, 1.0, 900.0);
        assert!((src_w_small - 900.0 * 0.93).abs() < 0.01);

        // Layout key changes whenever Markdown zoom or Source code font size changes.
        let md_k1 = flow_layout_key(&settings, Format::Markdown, 1.0, viewport);
        let md_k2 = flow_layout_key(&settings, Format::Markdown, 1.25, viewport);
        assert_ne!(md_k1, md_k2);

        let src_k1 = flow_layout_key(&settings, Format::Source, 1.0, viewport);
        settings.increase_code_font();
        let src_k2 = flow_layout_key(&settings, Format::Source, 1.0, viewport);
        assert_ne!(src_k1, src_k2);
    }

    #[test]
    fn horizontal_wheel_delta_selects_horizontal_gesture_and_clamps() {
        assert_eq!(horizontal_wheel_delta(true, 0.0, 40.0), Some(40.0));
        assert_eq!(horizontal_wheel_delta(true, 12.0, 40.0), Some(12.0));
        assert_eq!(horizontal_wheel_delta(false, 0.0, 40.0), None);
        assert_eq!(horizontal_wheel_delta(false, 70.0, 20.0), Some(70.0));
        assert_eq!(horizontal_wheel_delta(true, 0.0, 500.0), Some(160.0));
        assert_eq!(horizontal_wheel_delta(true, 0.0, -500.0), Some(-160.0));
    }
}
