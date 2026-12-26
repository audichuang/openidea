//! Lets the page of a background project tab give its graphics memory back.
//!
//! WebKit keeps the layers of a page whose web view stays in a window, and detaching the view made
//! tabs come back blank. Instead the view leaves the visible part of its window for one more frame
//! after the switch, which frees the layers, and the page draws them again before the tab is shown.
//! The page itself notices nothing. When it cannot draw in time, a picture of it covers the web view
//! until it does. Main thread only.
use crate::{
    macos::{native, set_window_occlusion_detection_enabled, web_view, webview_supports_prewarm},
    titlebar::{noted_window, same_window},
};
use objc2::{
    AnyThread, MainThreadMarker, Message, msg_send,
    rc::{Retained, autoreleasepool},
    runtime::AnyObject,
    sel,
};
use objc2_app_kit::{
    NSAutoresizingMaskOptions, NSBitmapImageFileType, NSBitmapImageRep, NSImage, NSView, NSWindow,
    NSWindowDidBecomeKeyNotification, NSWindowDidChangeOcclusionStateNotification, NSWindowOcclusionState,
    NSWindowOrderingMode, NSWindowWillCloseNotification,
};
use objc2_foundation::{
    NSData, NSDictionary, NSNotification, NSNotificationCenter, NSPoint, NSRunLoop, NSRunLoopCommonModes, NSTimer,
};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    ptr::NonNull,
    time::Duration,
};
use tauri::WebviewWindow;

/// Switching back and forth sooner than this costs nothing. WebKit waits as long before it frees
/// the graphics of a page that left its window.
const HIDE_AFTER: Duration = Duration::from_secs(10);

/// Farther left than any window is wide.
const OUT_OF_WINDOW: f64 = -100_000.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    /// In the background, for less than `HIDE_AFTER`.
    Waiting,
    /// Occlusion detection is off, so that WebKit still draws, while the picture is taken.
    Picturing,
    /// The view is out of its window; occlusion detection is off until the page has drawn that.
    Out,
    /// The view is back and the page has not drawn yet.
    Returning,
}

struct Tab<P> {
    generation: u64,
    stage: Stage,
    picture: Option<P>,
}

/// Background tabs by the address of their window.
struct Tabs<P> {
    next: u64,
    tabs: HashMap<usize, Tab<P>>,
}

impl<P> Tabs<P> {
    /// None when the tab already has an entry: another switch must not restart the clock.
    fn wait(&mut self, window: usize) -> Option<u64> {
        if self.tabs.contains_key(&window) {
            return None;
        }
        self.next += 1;
        self.tabs.insert(window, Tab { generation: self.next, stage: Stage::Waiting, picture: None });
        Some(self.next)
    }

    /// Moves the tab on, unless it was shown or closed since `generation`.
    fn advance(&mut self, window: usize, generation: u64, from: Stage, to: Stage) -> bool {
        match self.tabs.get_mut(&window) {
            Some(tab) if tab.generation == generation && tab.stage == from => {
                tab.stage = to;
                true
            }
            _ => false,
        }
    }

    fn forget(&mut self, window: usize, generation: u64) -> Option<Tab<P>> {
        self.tabs.get(&window).filter(|tab| tab.generation == generation)?;
        self.tabs.remove(&window)
    }

    /// The stage the tab was in. One whose view left the window stays until it has drawn again, and gets
    /// a new generation: a frame asked for by an earlier call ends nothing.
    fn show(&mut self, window: usize) -> Option<(Stage, u64)> {
        let tab = self.tabs.get_mut(&window)?;
        let was = tab.stage;
        if matches!(was, Stage::Waiting | Stage::Picturing) {
            return self.tabs.remove(&window).map(|tab| (was, tab.generation));
        }
        self.next += 1;
        tab.generation = self.next;
        tab.stage = Stage::Returning;
        Some((was, self.next))
    }
}

struct Picture {
    window: WebviewWindow,
    jpeg: Vec<u8>,
    cover: Option<Retained<NSView>>,
}

impl Drop for Picture {
    fn drop(&mut self) {
        if let Some(cover) = self.cover.take() {
            cover.removeFromSuperview();
            tracing::info!("probe: cover off");
        }
    }
}

thread_local! {
    static TABS: RefCell<Tabs<Picture>> = RefCell::new(Tabs { next: 0, tabs: HashMap::new() });
    static OBSERVING: Cell<bool> = const { Cell::new(false) };
}

fn id(window: &NSWindow) -> usize {
    std::ptr::from_ref(window) as usize
}

fn supported(view: &NSView) -> bool {
    webview_supports_prewarm(view) && unsafe { msg_send![view, respondsToSelector: sel!(_setClipsToVisibleRect:)] }
}

/// WebKit draws only what the window's bounds leave of the view. Its size and its page stay the same.
fn set_in_window(view: &NSView, inside: bool) {
    view.setFrameOrigin(NSPoint::new(if inside { 0.0 } else { OUT_OF_WINDOW }, view.frame().origin.y));
    // Also on the way back: a page that reloaded while out started with the empty part, and WebKit would
    // not tell it that clipping ended. `drawn` ends it.
    clip(view, true);
}

fn clip(view: &NSView, on: bool) {
    let _: () = unsafe { msg_send![view, _setClipsToVisibleRect: on] };
}

/// Calls `f` once the page has drawn. After `moved` (`set_in_window`) WebKit sends the page its new visible
/// part from a zero timer, so ask for the frame after that timer, or it may be one of the old part.
pub fn after_drawn(view: &NSView, moved: bool, f: impl Fn() + 'static) {
    let view = view.retain();
    let drawn = block2::RcBlock::new(f);
    let ask = move || {
        let _: () = unsafe { msg_send![&*view, _doAfterNextPresentationUpdate: &*drawn] };
    };
    if !moved {
        return ask();
    }
    let ask = block2::RcBlock::new(move |_: NonNull<NSTimer>| ask());
    unsafe {
        let timer = NSTimer::timerWithTimeInterval_repeats_block(0.0, false, &ask);
        NSRunLoop::mainRunLoop().addTimer_forMode(&timer, NSRunLoopCommonModes);
    }
}

/// Whether the group of `window` shows another tab. AppKit updates this at once, occlusion later.
fn another_tab_shown(window: &NSWindow) -> bool {
    window.tabGroup().and_then(|group| group.selectedWindow()).is_some_and(|selected| !same_window(&selected, window))
}

fn in_background(window: &NSWindow) -> bool {
    !window.occlusionState().contains(NSWindowOcclusionState::Visible)
        && window.attachedSheet().is_none()
        && another_tab_shown(window)
}

/// Frees the layers of `window` if its group shows another tab and keeps doing so.
pub fn schedule(window: &WebviewWindow) {
    let after = std::fs::read_to_string("/tmp/oi-bg-hide-ms")
        .ok()
        .and_then(|ms| ms.trim().parse().ok())
        .map_or(HIDE_AFTER, Duration::from_millis);
    if after.is_zero() {
        return;
    }
    let Some(native) = native(window).filter(|native| another_tab_shown(native)) else { return };
    let window_id = id(native);
    let Some(generation) = TABS.with_borrow_mut(|tabs| tabs.wait(window_id)) else { return };
    observe();
    let target = window.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(after).await;
        let window = target.clone();
        let _ = window.run_on_main_thread(move || take_picture(&target, generation));
    });
}

fn take_picture(window: &WebviewWindow, generation: u64) {
    let Some(native) = native(window) else { return };
    let window_id = id(native);
    if !TABS.with_borrow_mut(|tabs| tabs.advance(window_id, generation, Stage::Waiting, Stage::Picturing)) {
        return;
    }
    let view = web_view(native).filter(|view| in_background(native) && supported(view));
    let Some(view) = view else {
        TABS.with_borrow_mut(|tabs| tabs.forget(window_id, generation));
        return;
    };
    set_window_occlusion_detection_enabled(&view, false);
    let target = window.clone();
    let block = block2::RcBlock::new(move |image: *mut NSImage, _error: *mut AnyObject| {
        let image = unsafe { image.as_ref() }
            .and_then(|image| unsafe { image.CGImageForProposedRect_context_hints(std::ptr::null_mut(), None, None) });
        let window = target.clone();
        tauri::async_runtime::spawn_blocking(move || {
            let jpeg = autoreleasepool(|_| {
                let bitmap = NSBitmapImageRep::initWithCGImage(NSBitmapImageRep::alloc(), &*image?);
                // SAFETY: an empty property dictionary is valid for every file type.
                let jpeg = unsafe {
                    bitmap.representationUsingType_properties(NSBitmapImageFileType::JPEG, &NSDictionary::new())
                }?;
                Some(jpeg.to_vec())
            });
            let target = window.clone();
            let _ = window.run_on_main_thread(move || move_out(&target, generation, jpeg));
        });
    });
    let configuration: Option<&AnyObject> = None;
    unsafe {
        let _: () = msg_send![&*view, takeSnapshotWithConfiguration: configuration, completionHandler: &*block];
    }
}

fn move_out(window: &WebviewWindow, generation: u64, jpeg: Option<Vec<u8>>) {
    let Some(native) = native(window) else { return };
    let (window_id, Some(view)) = (id(native), web_view(native)) else { return };
    if !TABS.with_borrow_mut(|tabs| tabs.advance(window_id, generation, Stage::Picturing, Stage::Out)) {
        return;
    }
    let Some(jpeg) = jpeg.filter(|_| in_background(native)) else {
        TABS.with_borrow_mut(|tabs| tabs.forget(window_id, generation));
        set_window_occlusion_detection_enabled(&view, true);
        return;
    };
    TABS.with_borrow_mut(|tabs| {
        if let Some(tab) = tabs.tabs.get_mut(&window_id) {
            tab.picture = Some(Picture { window: window.clone(), jpeg, cover: None });
        }
    });
    set_in_window(&view, false);
    let hidden = view.clone();
    after_drawn(&view, true, move || {
        if TABS.with_borrow_mut(|tabs| tabs.advance(window_id, generation, Stage::Out, Stage::Out)) {
            set_window_occlusion_detection_enabled(&hidden, true);
            tracing::info!("probe: hidden");
        }
    });
}

/// Has a page without layers draw again. `true` until it has, see `after_drawn`.
pub fn show(native: &NSWindow) -> bool {
    let window_id = id(native);
    let Some((was, generation)) = TABS.with_borrow_mut(|tabs| tabs.show(window_id)) else { return false };
    let Some(view) = web_view(native) else { return false };
    if matches!(was, Stage::Picturing | Stage::Out) {
        set_window_occlusion_detection_enabled(&view, true);
    }
    if matches!(was, Stage::Waiting | Stage::Picturing) {
        return false;
    }
    if was == Stage::Out {
        set_in_window(&view, true);
    }
    // Also when it was already returning: the window may have another size by now.
    let returning = view.clone();
    after_drawn(&view, true, move || drawn(&returning, window_id, generation));
    true
}

fn drawn(view: &NSView, window_id: usize, generation: u64) {
    let Some(tab) = TABS.with_borrow_mut(|tabs| tabs.forget(window_id, generation)) else { return };
    clip(view, false);
    // The user can have left again before the page drew; that switch found the tab still here.
    if let Some(picture) = tab.picture {
        schedule(&picture.window);
    }
}

/// `show` for a window that is about to be visible: until the page has drawn, its picture covers it.
pub fn show_now(native: &NSWindow) {
    if !show(native) {
        return;
    }
    let (Some(view), Some(content), Some(mtm)) = (web_view(native), native.contentView(), MainThreadMarker::new())
    else {
        return;
    };
    TABS.with_borrow_mut(|tabs| {
        let Some(picture) = tabs.tabs.get_mut(&id(native)).and_then(|tab| tab.picture.as_mut()) else { return };
        if picture.cover.is_some() {
            return;
        }
        let Some(image) = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(&picture.jpeg)) else { return };
        // A sibling of the web view, not a subview: it keeps clicks on the old picture from the page.
        let cover = NSView::initWithFrame(mtm.alloc(), view.frame());
        cover.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        cover.setWantsLayer(true);
        unsafe {
            let layer: Option<Retained<AnyObject>> = msg_send![&*cover, layer];
            let Some(layer) = layer else { return };
            let _: () = msg_send![&*layer, setContents: &*image];
        }
        content.addSubview_positioned_relativeTo(&cover, NSWindowOrderingMode::Above, Some(&view));
        tracing::info!(jpeg = picture.jpeg.len(), "probe: cover on");
        picture.cover = Some(cover);
    });
}

/// Before `leaving` leaves its group: AppKit shows a tab next to it instead, so have both ready.
pub fn show_neighbours(leaving: &NSWindow) {
    if another_tab_shown(leaving) {
        return;
    }
    let Some(tabs) = leaving.tabbedWindows() else { return };
    let tabs: Vec<_> = tabs.iter().collect();
    let Some(at) = tabs.iter().position(|tab| same_window(tab, leaving)) else { return };
    for tab in [at.checked_sub(1), Some(at + 1)].into_iter().flatten().filter_map(|at| tabs.get(at)) {
        // One whose view is still in its window has its layers.
        if TABS.with_borrow(|tabs| tabs.tabs.get(&id(tab)).is_some_and(|tab| tab.picture.is_some())) {
            show_now(tab);
        }
    }
}

/// AppKit also selects tabs by itself: the Window menu, or the next tab when one closes.
fn observe() {
    if OBSERVING.replace(true) {
        return;
    }
    let center = NSNotificationCenter::defaultCenter();
    let shown = block2::RcBlock::new(|note: NonNull<NSNotification>| {
        let Some(window) = noted_window(note) else { return };
        if window.isKeyWindow() || window.occlusionState().contains(NSWindowOcclusionState::Visible) {
            show_now(&window);
        }
    });
    let closed = block2::RcBlock::new(|note: NonNull<NSNotification>| {
        let Some(window) = noted_window(note) else { return };
        drop(TABS.with_borrow_mut(|tabs| tabs.tabs.remove(&id(&window))));
        show_neighbours(&window);
    });
    unsafe {
        for (name, block) in [
            (NSWindowDidBecomeKeyNotification, &shown),
            (NSWindowDidChangeOcclusionStateNotification, &shown),
            (NSWindowWillCloseNotification, &closed),
        ] {
            // Kept for the life of the app.
            std::mem::forget(center.addObserverForName_object_queue_usingBlock(Some(name), None, None, block));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Stage, Tabs};
    use std::collections::HashMap;

    fn tabs() -> Tabs<()> {
        Tabs { next: 0, tabs: HashMap::new() }
    }

    fn out(tabs: &mut Tabs<()>, window: usize) -> u64 {
        let generation = tabs.wait(window).unwrap();
        assert!(tabs.advance(window, generation, Stage::Waiting, Stage::Picturing));
        assert!(tabs.advance(window, generation, Stage::Picturing, Stage::Out));
        generation
    }

    #[test]
    fn a_second_switch_keeps_the_first_clock() {
        let mut tabs = tabs();
        let first = tabs.wait(1).unwrap();
        assert_eq!(tabs.wait(1), None);
        assert!(tabs.advance(1, first, Stage::Waiting, Stage::Picturing));
    }

    #[test]
    fn a_tab_shown_before_its_view_left_the_window_stays_as_it_is() {
        for stage in [Stage::Waiting, Stage::Picturing] {
            let mut tabs = tabs();
            let generation = tabs.wait(1).unwrap();
            if stage == Stage::Picturing {
                assert!(tabs.advance(1, generation, Stage::Waiting, stage));
            }
            assert_eq!(tabs.show(1), Some((stage, generation)));
            assert!(!tabs.advance(1, generation, Stage::Picturing, Stage::Out));
            // The next switch away starts over, and the old picture cannot hide that round either.
            let next = tabs.wait(1).unwrap();
            assert!(tabs.advance(1, next, Stage::Waiting, Stage::Picturing));
            assert!(!tabs.advance(1, generation, Stage::Picturing, Stage::Out));
        }
    }

    #[test]
    fn a_tab_shown_before_its_page_drew_out_of_the_window_is_not_taken_for_out() {
        let mut tabs = tabs();
        let generation = out(&mut tabs, 1);
        let (was, returning) = tabs.show(1).unwrap();
        assert_eq!(was, Stage::Out);
        assert!(!tabs.advance(1, generation, Stage::Out, Stage::Out));
        assert!(!tabs.advance(1, returning, Stage::Out, Stage::Out));
    }

    #[test]
    fn a_shown_tab_keeps_its_picture_until_its_own_page_has_drawn() {
        let mut tabs = tabs();
        let old = out(&mut tabs, 1);
        let (_, shown) = tabs.show(1).unwrap();
        // Left again before the page drew: this round waits for the frame, then a new one starts.
        assert_eq!(tabs.wait(1), None);
        assert!(tabs.forget(1, old).is_none());
        assert!(tabs.forget(1, shown).is_some());
        out(&mut tabs, 1);
        assert!(tabs.forget(1, shown).is_none());
        assert_eq!(tabs.show(1).map(|(was, _)| was), Some(Stage::Out));
    }

    #[test]
    fn a_frame_asked_for_by_an_earlier_show_does_not_uncover_a_later_one() {
        let mut tabs = tabs();
        out(&mut tabs, 1);
        tabs.tabs.get_mut(&1).unwrap().picture = Some(());
        // Shown, left before the page drew, and shown again at another size.
        let (_, first) = tabs.show(1).unwrap();
        assert_eq!(tabs.wait(1), None);
        let (was, second) = tabs.show(1).unwrap();
        assert_eq!(was, Stage::Returning);
        // The first frame arrives late.
        assert!(tabs.forget(1, first).is_none());
        assert!(tabs.tabs[&1].picture.is_some());
        assert!(tabs.forget(1, second).is_some());
    }
}
