//! Viewport-driven PDF rendering scheduler on a single dedicated PDFium thread.
//!
//! Renders razor-sharp full pages (or a single seamless viewport clip when
//! deeply zoomed) with strict priority selection and cooperative `IFSDK_PAUSE`
//! cancellation. During normal/slow reading it prioritizes visible sharp pages
//! and prefetches sharp neighbor pages strictly along the scroll direction so
//! pages never appear blurry or show tile seams.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use gpui::RenderImage;

use crate::app::PageKey;
use crate::doc::pdfium::PdfSession;

/// Width in device pixels for fallback previews during extreme-speed scrollbar dragging.
pub(crate) const PREVIEW_WIDTH_PX: u32 = 360;
const EVENT_QUEUE_CAPACITY: usize = 16;
const MAX_FAILED_ENTRIES: usize = 256;

/// Scroll velocity (pages/sec) above which sharp page renders pause in favor of
/// fast previews until scrolling slows down. Set high so normal wheel scrolling
/// always renders razor-sharp pages immediately.
pub(crate) const FAST_SCROLL_VELOCITY_THRESHOLD: f32 = 12.0;

#[derive(Clone, Debug)]
pub(crate) struct PageRenderTarget {
    pub key: PageKey,
    pub lcd_text: bool,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ViewportState {
    pub book_id: u64,
    pub session: Option<Arc<PdfSession>>,
    pub visible_sharp: Vec<PageRenderTarget>,
    pub visible_previews: Vec<(usize, u32, u32)>,
    pub prefetch_forward_sharp: Vec<PageRenderTarget>,
    pub prefetch_backward_sharp: Vec<PageRenderTarget>,
    pub prefetch_previews: Vec<(usize, u32, u32)>,
    pub scroll_velocity: f32,
    pub scroll_direction: i8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ActiveTaskKind {
    Sharp { book_id: u64, key: PageKey },
    Preview { book_id: u64, page: usize },
    PrefetchSharp { book_id: u64, key: PageKey },
    PrefetchPreview { book_id: u64, page: usize },
}

enum SelectedTask {
    Sharp {
        book_id: u64,
        session: Arc<PdfSession>,
        target: PageRenderTarget,
        is_prefetch: bool,
    },
    Preview {
        book_id: u64,
        session: Arc<PdfSession>,
        page: usize,
        w: u32,
        h: u32,
        is_prefetch: bool,
    },
}

pub(crate) enum RenderEvent {
    SharpReady {
        book_id: u64,
        key: PageKey,
        image: Arc<RenderImage>,
    },
    PreviewReady {
        book_id: u64,
        page: usize,
        image: Arc<RenderImage>,
    },
    SharpError {
        book_id: u64,
        key: PageKey,
        error: String,
    },
}

struct SchedulerShared {
    viewport: ViewportState,
    ready_sharp: HashSet<(u64, PageKey)>,
    ready_previews: HashSet<(u64, usize)>,
    failed_sharp: HashSet<(u64, PageKey)>,
    failed_previews: HashSet<(u64, usize)>,
    active: Option<ActiveTaskKind>,
    active_book_id: u64,
    shutdown: bool,
}

pub(crate) struct PdfScheduler {
    shared: Arc<(Mutex<SchedulerShared>, Condvar)>,
    active_cancel: Arc<AtomicBool>,
    events_rx: Receiver<RenderEvent>,
    worker: Option<JoinHandle<()>>,
}

impl PdfScheduler {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::sync_channel(EVENT_QUEUE_CAPACITY);
        let shared = Arc::new((
            Mutex::new(SchedulerShared {
                viewport: ViewportState::default(),
                ready_sharp: HashSet::new(),
                ready_previews: HashSet::new(),
                failed_sharp: HashSet::new(),
                failed_previews: HashSet::new(),
                active: None,
                active_book_id: 0,
                shutdown: false,
            }),
            Condvar::new(),
        ));
        let active_cancel = Arc::new(AtomicBool::new(false));
        let worker_shared = shared.clone();
        let worker_cancel = active_cancel.clone();
        let worker = thread::Builder::new()
            .name("iris-pdf-worker".to_string())
            .spawn(move || worker_loop(worker_shared, worker_cancel, tx))
            .ok();

        Self {
            shared,
            active_cancel,
            events_rx: rx,
            worker,
        }
    }

    pub fn update_viewport(&self, viewport: ViewportState) {
        let (lock, cv) = &*self.shared;
        let Ok(mut state) = lock.lock() else {
            return;
        };
        if state.active_book_id != viewport.book_id {
            state.ready_sharp.clear();
            state.ready_previews.clear();
            state.failed_sharp.clear();
            state.failed_previews.clear();
            state.active_book_id = viewport.book_id;
        } else {
            let prev = &state.viewport;
            let prev_fast = prev.scroll_velocity > FAST_SCROLL_VELOCITY_THRESHOLD;
            let next_fast = viewport.scroll_velocity > FAST_SCROLL_VELOCITY_THRESHOLD;
            if prev_fast == next_fast
                && prev.scroll_direction == viewport.scroll_direction
                && prev.visible_sharp.len() == viewport.visible_sharp.len()
                && prev
                    .visible_sharp
                    .iter()
                    .zip(viewport.visible_sharp.iter())
                    .all(|(a, b)| a.key == b.key && a.lcd_text == b.lcd_text)
                && prev.visible_previews == viewport.visible_previews
                && prev.prefetch_forward_sharp.len() == viewport.prefetch_forward_sharp.len()
                && prev
                    .prefetch_forward_sharp
                    .iter()
                    .zip(viewport.prefetch_forward_sharp.iter())
                    .all(|(a, b)| a.key == b.key && a.lcd_text == b.lcd_text)
                && prev.prefetch_backward_sharp.len() == viewport.prefetch_backward_sharp.len()
                && prev
                    .prefetch_backward_sharp
                    .iter()
                    .zip(viewport.prefetch_backward_sharp.iter())
                    .all(|(a, b)| a.key == b.key && a.lcd_text == b.lcd_text)
                && prev.prefetch_previews == viewport.prefetch_previews
            {
                return;
            }
        }
        let should_cancel = state
            .active
            .is_some_and(|active| task_is_stale(active, &viewport, &state.ready_sharp));
        if should_cancel {
            self.active_cancel.store(true, Ordering::Relaxed);
        }
        state.viewport = viewport;
        cv.notify_one();
    }

    pub fn clear(&self) {
        self.active_cancel.store(true, Ordering::Relaxed);
        let (lock, cv) = &*self.shared;
        if let Ok(mut state) = lock.lock() {
            state.viewport = ViewportState::default();
            state.ready_sharp.clear();
            state.ready_previews.clear();
            state.failed_sharp.clear();
            state.failed_previews.clear();
            state.active_book_id = 0;
            cv.notify_one();
        }
    }

    pub fn mark_sharp_evicted(&self, book_id: u64, key: PageKey) {
        let (lock, _) = &*self.shared;
        if let Ok(mut state) = lock.lock() {
            state.ready_sharp.remove(&(book_id, key));
            state.failed_sharp.remove(&(book_id, key));
        }
    }

    pub fn mark_preview_evicted(&self, book_id: u64, page: usize) {
        let (lock, _) = &*self.shared;
        if let Ok(mut state) = lock.lock() {
            state.ready_previews.remove(&(book_id, page));
            state.failed_previews.remove(&(book_id, page));
        }
    }

    pub fn clear_failed(&self, book_id: u64) {
        let (lock, cv) = &*self.shared;
        if let Ok(mut state) = lock.lock() {
            state.failed_sharp.retain(|(id, _)| *id != book_id);
            state.failed_previews.retain(|(id, _)| *id != book_id);
            cv.notify_one();
        }
    }

    pub fn drain_events(&self) -> Vec<RenderEvent> {
        let mut out = Vec::new();
        while let Ok(ev) = self.events_rx.try_recv() {
            out.push(ev);
        }
        out
    }

    pub fn has_pending_or_active(&self) -> bool {
        let (lock, _) = &*self.shared;
        let Ok(state) = lock.lock() else {
            return false;
        };
        if state.active.is_some() {
            return true;
        }
        pick_next_task(&state).is_some()
    }
}

impl Drop for PdfScheduler {
    fn drop(&mut self) {
        self.active_cancel.store(true, Ordering::Relaxed);
        let (lock, cv) = &*self.shared;
        if let Ok(mut state) = lock.lock() {
            state.shutdown = true;
            state.viewport.session = None;
            cv.notify_all();
        }
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

fn task_is_stale(
    active: ActiveTaskKind,
    vp: &ViewportState,
    ready_sharp: &HashSet<(u64, PageKey)>,
) -> bool {
    let is_fast = vp.scroll_velocity > FAST_SCROLL_VELOCITY_THRESHOLD;
    let has_missing_visible_sharp = !is_fast
        && vp
            .visible_sharp
            .iter()
            .any(|t| !ready_sharp.contains(&(vp.book_id, t.key)));
    match active {
        ActiveTaskKind::Sharp { book_id, key } => {
            book_id != vp.book_id
                || is_fast
                || !vp.visible_sharp.iter().any(|t| t.key == key)
        }
        ActiveTaskKind::Preview { book_id, page } => {
            book_id != vp.book_id || !vp.visible_previews.iter().any(|(p, _, _)| *p == page)
        }
        ActiveTaskKind::PrefetchSharp { book_id, key } => {
            book_id != vp.book_id
                || is_fast
                || has_missing_visible_sharp
                || (!vp.prefetch_forward_sharp.iter().any(|t| t.key == key)
                    && !vp.prefetch_backward_sharp.iter().any(|t| t.key == key))
        }
        ActiveTaskKind::PrefetchPreview { book_id, page } => {
            book_id != vp.book_id
                || has_missing_visible_sharp
                || (!vp.visible_previews.iter().any(|(p, _, _)| *p == page)
                    && !vp.prefetch_previews.iter().any(|(p, _, _)| *p == page))
        }
    }
}

fn pick_next_task(state: &SchedulerShared) -> Option<SelectedTask> {
    let vp = &state.viewport;
    let session = vp.session.as_ref()?;
    let book_id = vp.book_id;
    let is_fast = vp.scroll_velocity > FAST_SCROLL_VELOCITY_THRESHOLD;

    if is_fast {
        // Only render quick low-res previews while flying with the scrollbar.
        for &(page, w, h) in &vp.visible_previews {
            if !state.ready_previews.contains(&(book_id, page))
                && !state.failed_previews.contains(&(book_id, page))
            {
                return Some(SelectedTask::Preview {
                    book_id,
                    session: session.clone(),
                    page,
                    w: w.max(1),
                    h: h.max(1),
                    is_prefetch: false,
                });
            }
        }
        for &(page, w, h) in &vp.prefetch_previews {
            if !state.ready_previews.contains(&(book_id, page))
                && !state.failed_previews.contains(&(book_id, page))
            {
                return Some(SelectedTask::Preview {
                    book_id,
                    session: session.clone(),
                    page,
                    w: w.max(1),
                    h: h.max(1),
                    is_prefetch: true,
                });
            }
        }
        return None;
    }

    // Priority 1 (Critical): sharp visible pages directly — zero blur during normal reading.
    for target in &vp.visible_sharp {
        if !state.ready_sharp.contains(&(book_id, target.key))
            && !state.failed_sharp.contains(&(book_id, target.key))
        {
            return Some(SelectedTask::Sharp {
                book_id,
                session: session.clone(),
                target: target.clone(),
                is_prefetch: false,
            });
        }
    }

    // Priority 2 (High): sharp neighbor pages ahead in scroll direction.
    for target in &vp.prefetch_forward_sharp {
        if !state.ready_sharp.contains(&(book_id, target.key))
            && !state.failed_sharp.contains(&(book_id, target.key))
        {
            return Some(SelectedTask::Sharp {
                book_id,
                session: session.clone(),
                target: target.clone(),
                is_prefetch: true,
            });
        }
    }

    // Priority 3 (Medium): sharp neighbor page behind current position.
    for target in &vp.prefetch_backward_sharp {
        if !state.ready_sharp.contains(&(book_id, target.key))
            && !state.failed_sharp.contains(&(book_id, target.key))
        {
            return Some(SelectedTask::Sharp {
                book_id,
                session: session.clone(),
                target: target.clone(),
                is_prefetch: true,
            });
        }
    }

    // Priority 4 (Low): lightweight fallback previews for fast scrollbar jumps.
    for &(page, w, h) in vp.visible_previews.iter().chain(vp.prefetch_previews.iter()) {
        if !state.ready_previews.contains(&(book_id, page))
            && !state.failed_previews.contains(&(book_id, page))
        {
            return Some(SelectedTask::Preview {
                book_id,
                session: session.clone(),
                page,
                w: w.max(1),
                h: h.max(1),
                is_prefetch: true,
            });
        }
    }

    None
}

fn send_event_bounded(
    tx: &SyncSender<RenderEvent>,
    lock: &Mutex<SchedulerShared>,
    mut event: RenderEvent,
) -> bool {
    loop {
        match tx.try_send(event) {
            Ok(()) => return true,
            Err(TrySendError::Disconnected(_)) => return false,
            Err(TrySendError::Full(returned)) => {
                if let Ok(state) = lock.lock()
                    && state.shutdown
                {
                    return false;
                }
                event = returned;
                thread::sleep(Duration::from_millis(2));
            }
        }
    }
}

fn worker_loop(
    shared: Arc<(Mutex<SchedulerShared>, Condvar)>,
    cancel: Arc<AtomicBool>,
    tx: SyncSender<RenderEvent>,
) {
    let (lock, cv) = &*shared;
    loop {
        let task = {
            let Ok(mut state) = lock.lock() else {
                return;
            };
            loop {
                if state.shutdown {
                    return;
                }
                if let Some(next) = pick_next_task(&state) {
                    state.active = Some(match &next {
                        SelectedTask::Sharp {
                            book_id,
                            target,
                            is_prefetch: false,
                            ..
                        } => ActiveTaskKind::Sharp {
                            book_id: *book_id,
                            key: target.key,
                        },
                        SelectedTask::Sharp {
                            book_id,
                            target,
                            is_prefetch: true,
                            ..
                        } => ActiveTaskKind::PrefetchSharp {
                            book_id: *book_id,
                            key: target.key,
                        },
                        SelectedTask::Preview {
                            book_id,
                            page,
                            is_prefetch: false,
                            ..
                        } => ActiveTaskKind::Preview {
                            book_id: *book_id,
                            page: *page,
                        },
                        SelectedTask::Preview {
                            book_id,
                            page,
                            is_prefetch: true,
                            ..
                        } => ActiveTaskKind::PrefetchPreview {
                            book_id: *book_id,
                            page: *page,
                        },
                    });
                    cancel.store(false, Ordering::Relaxed);
                    break next;
                }
                state.active = None;
                let Ok(guard) = cv.wait(state) else {
                    return;
                };
                state = guard;
            }
        };

        let started = Instant::now();
        match task {
            SelectedTask::Sharp {
                book_id,
                session,
                target,
                is_prefetch: _,
            } => {
                let clip = target.key.clip.map(|c| (c.left, c.top, c.right, c.bottom));
                let res = session.render_region_cancellable(
                    target.key.page,
                    target.key.width_px.max(1) as i32,
                    target.key.height_px.max(1) as i32,
                    clip,
                    target.lcd_text,
                    Some(&cancel),
                );
                let event = match res {
                    Ok(Some(image)) => {
                        crate::telemetry::record_page_render(started.elapsed());
                        Some((
                            true,
                            Some(RenderEvent::SharpReady {
                                book_id,
                                key: target.key,
                                image,
                            }),
                        ))
                    }
                    Ok(None) => None,
                    Err(error) => Some((
                        false,
                        Some(RenderEvent::SharpError {
                            book_id,
                            key: target.key,
                            error,
                        }),
                    )),
                };
                // Mark ready/failed BEFORE sending so a fast eviction on the UI thread
                // can never race ahead of `ready_sharp.insert`.
                let mut send_ev = None;
                if let Ok(mut state) = lock.lock() {
                    state.active = None;
                    if let Some((completed_ok, ev)) = event
                        && state.active_book_id == book_id
                    {
                        if completed_ok {
                            state.ready_sharp.insert((book_id, target.key));
                        } else {
                            if state.failed_sharp.len() >= MAX_FAILED_ENTRIES {
                                state.failed_sharp.clear();
                            }
                            state.failed_sharp.insert((book_id, target.key));
                        }
                        send_ev = ev;
                    }
                }
                if let Some(ev) = send_ev
                    && !send_event_bounded(&tx, lock, ev)
                {
                    return;
                }
            }
            SelectedTask::Preview {
                book_id,
                session,
                page,
                w,
                h,
                is_prefetch: _,
            } => {
                let res = session.render_region_cancellable(
                    page,
                    w as i32,
                    h as i32,
                    None,
                    false,
                    Some(&cancel),
                );
                let event = match res {
                    Ok(Some(image)) => {
                        crate::telemetry::record_preview_render(started.elapsed());
                        Some((
                            true,
                            Some(RenderEvent::PreviewReady {
                                book_id,
                                page,
                                image,
                            }),
                        ))
                    }
                    Ok(None) => None,
                    Err(_) => Some((false, None)),
                };
                let mut send_ev = None;
                if let Ok(mut state) = lock.lock() {
                    state.active = None;
                    if let Some((completed_ok, ev)) = event
                        && state.active_book_id == book_id
                    {
                        if completed_ok {
                            state.ready_previews.insert((book_id, page));
                        } else {
                            if state.failed_previews.len() >= MAX_FAILED_ENTRIES {
                                state.failed_previews.clear();
                            }
                            state.failed_previews.insert((book_id, page));
                        }
                        send_ev = ev;
                    }
                }
                if let Some(ev) = send_ev
                    && !send_event_bounded(&tx, lock, ev)
                {
                    return;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normal_scroll_prioritizes_sharp_visible_then_forward_prefetch() {
        let k_cur = PageKey {
            page: 5,
            width_px: 1000,
            height_px: 1400,
            clip: None,
        };
        let k_next = PageKey {
            page: 6,
            width_px: 1000,
            height_px: 1400,
            clip: None,
        };
        let shared = SchedulerShared {
            viewport: ViewportState {
                book_id: 1,
                session: None,
                visible_sharp: vec![PageRenderTarget {
                    key: k_cur,
                    lcd_text: false,
                }],
                visible_previews: vec![(5, 360, 504)],
                prefetch_forward_sharp: vec![PageRenderTarget {
                    key: k_next,
                    lcd_text: false,
                }],
                prefetch_backward_sharp: Vec::new(),
                prefetch_previews: vec![(6, 360, 504)],
                scroll_velocity: 3.0, // normal scrolling, well below 12.0 threshold
                scroll_direction: 1,
            },
            ready_sharp: HashSet::new(),
            ready_previews: HashSet::new(),
            failed_sharp: HashSet::new(),
            failed_previews: HashSet::new(),
            active: None,
            active_book_id: 1,
            shutdown: false,
        };
        // With no session, pick_next_task returns None; verify cancellation rules directly.
        assert!(!task_is_stale(
            ActiveTaskKind::Sharp {
                book_id: 1,
                key: k_cur
            },
            &shared.viewport,
            &shared.ready_sharp
        ));
        assert!(task_is_stale(
            ActiveTaskKind::PrefetchSharp {
                book_id: 1,
                key: k_next
            },
            &shared.viewport,
            &shared.ready_sharp
        ));
        // Once visible sharp page is ready, forward sharp prefetch is no longer stale.
        let mut ready = HashSet::new();
        ready.insert((1, k_cur));
        assert!(!task_is_stale(
            ActiveTaskKind::PrefetchSharp {
                book_id: 1,
                key: k_next
            },
            &shared.viewport,
            &ready
        ));
    }

    #[test]
    fn fast_scrollbar_drag_cancels_sharp_render() {
        let k_cur = PageKey {
            page: 5,
            width_px: 1000,
            height_px: 1400,
            clip: None,
        };
        let vp = ViewportState {
            book_id: 1,
            visible_sharp: vec![PageRenderTarget {
                key: k_cur,
                lcd_text: false,
            }],
            visible_previews: vec![(5, 360, 504)],
            scroll_velocity: FAST_SCROLL_VELOCITY_THRESHOLD + 5.0,
            scroll_direction: 1,
            ..Default::default()
        };
        assert!(task_is_stale(
            ActiveTaskKind::Sharp {
                book_id: 1,
                key: k_cur
            },
            &vp,
            &HashSet::new()
        ));
    }

    #[test]
    fn scheduler_reads_test_pdf_and_cleans_up() {
        let path = std::path::PathBuf::from("for-test/Современные операционные системы.pdf");
        if !path.exists() {
            return;
        }
        let session = PdfSession::open(&path).expect("open PDFium session");
        assert_eq!(session.page_count(), 1120);
        let scheduler = PdfScheduler::new();
        let make_vp = |page: usize, vel: f32, dir: i8| {
            let aspect = session
                .page_metrics()
                .get(page)
                .map(|m| m.aspect())
                .unwrap_or(session.aspect());
            let w = 1120u32;
            let h = ((w as f32) * aspect).round().max(1.0) as u32;
            let pw = PREVIEW_WIDTH_PX;
            let ph = ((pw as f32) * aspect).round().max(1.0) as u32;
            ViewportState {
                book_id: 1,
                session: Some(session.clone()),
                visible_sharp: vec![PageRenderTarget {
                    key: PageKey {
                        page,
                        width_px: w,
                        height_px: h,
                        clip: None,
                    },
                    lcd_text: false,
                }],
                visible_previews: vec![(page, pw, ph)],
                prefetch_forward_sharp: if page + 1 < 1120 {
                    vec![PageRenderTarget {
                        key: PageKey {
                            page: page + 1,
                            width_px: w,
                            height_px: h,
                            clip: None,
                        },
                        lcd_text: false,
                    }]
                } else {
                    Vec::new()
                },
                prefetch_backward_sharp: Vec::new(),
                prefetch_previews: Vec::new(),
                scroll_velocity: vel,
                scroll_direction: dir,
            }
        };

        let t0 = Instant::now();
        scheduler.update_viewport(make_vp(100, 0.0, 1));
        let deadline = Instant::now() + std::time::Duration::from_secs(3);
        while scheduler.has_pending_or_active() && Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(2));
            let _ = scheduler.drain_events();
        }
        eprintln!(
            "2x-supersampled page + prefetch rendered in {:.1}ms",
            t0.elapsed().as_secs_f64() * 1000.0
        );
        scheduler.clear();
        drop(scheduler);
        assert_eq!(PdfSession::active_pages(), 0);
    }
}
