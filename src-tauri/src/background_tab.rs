//! Lets the page of a background project tab give its graphics memory back.
//!
//! WebKit keeps the layers of a page whose web view stays in a window, and detaching the view made
//! tabs come back blank. Instead the view leaves the visible part of its window for one more frame
//! after the switch, which frees the layers, and the page draws them again before the tab is shown.
//! The page itself notices nothing. When it cannot draw in time, a picture of it covers the web view
//! until it does. Main thread only.
use crate::{
    macos::{native, set_window_occlusion_detection_enabled, web_view, webview_supports_prewarm},
    titlebar::noted_window,
};
use objc2::{
    AllocAnyThread, Message, msg_send,
    rc::{Retained, autoreleasepool},
    runtime::{AnyClass, AnyObject},
    sel,
};
use objc2_app_kit::{
    NSBitmapImageFileType, NSBitmapImageRep, NSImage, NSView, NSWindow, NSWindowDidBecomeKeyNotification,
    NSWindowDidChangeOcclusionStateNotification, NSWindowOcclusionState, NSWindowWillCloseNotification,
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
    Hiding,
    Hidden,
    /// The view is back and the page has not drawn yet.
    Showing,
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

    /// The stage the tab was in. One whose view left the window stays until it has drawn again.
    fn show(&mut self, window: usize) -> Option<(Stage, u64)> {
        let tab = self.tabs.get_mut(&window)?;
        let was = (tab.stage, tab.generation);
        match tab.stage {
            Stage::Waiting | Stage::Picturing => drop(self.tabs.remove(&window)),
            Stage::Hiding | Stage::Hidden => tab.stage = Stage::Showing,
            Stage::Showing => {}
        }
        Some(was)
    }
}

type Layer = Retained<AnyObject>;

struct Picture {
    window: WebviewWindow,
    jpeg: Vec<u8>,
    cover: Option<Layer>,
}

impl Drop for Picture {
    fn drop(&mut self) {
        if let Some(cover) = self.cover.take() {
            let _: () = unsafe { msg_send![&*cover, removeFromSuperlayer] };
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
    let _: () = unsafe { msg_send![view, _setClipsToVisibleRect: !inside] };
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

/// Whether the group of `window` shows another tab.
fn in_background(window: &NSWindow) -> bool {
    !window.occlusionState().contains(NSWindowOcclusionState::Visible)
        && window.attachedSheet().is_none()
        && window
            .tabGroup()
            .and_then(|group| group.selectedWindow())
            .is_some_and(|selected| !std::ptr::eq(Retained::as_ptr(&selected), window))
}

/// Frees the layers of `window`, a tab of a group that shows another one, if it stays there.
pub fn schedule(window: &WebviewWindow) {
    let Some(native) = native(window) else { return };
    let window_id = id(native);
    let Some(generation) = TABS.with_borrow_mut(|tabs| tabs.wait(window_id)) else { return };
    observe();
    let target = window.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(HIDE_AFTER).await;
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
    if !TABS.with_borrow_mut(|tabs| tabs.advance(window_id, generation, Stage::Picturing, Stage::Hiding)) {
        return;
    }
    let Some(jpeg) = jpeg else {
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
        if TABS.with_borrow_mut(|tabs| tabs.advance(window_id, generation, Stage::Hiding, Stage::Hidden)) {
            set_window_occlusion_detection_enabled(&hidden, true);
        }
    });
}

/// Has a page without layers draw again. `true` until it has, see `after_drawn`.
pub fn show(native: &NSWindow) -> bool {
    let window_id = id(native);
    let Some((was, generation)) = TABS.with_borrow_mut(|tabs| tabs.show(window_id)) else { return false };
    let Some(view) = web_view(native) else { return false };
    if matches!(was, Stage::Picturing | Stage::Hiding) {
        set_window_occlusion_detection_enabled(&view, true);
    }
    if matches!(was, Stage::Hiding | Stage::Hidden) {
        set_in_window(&view, true);
        after_drawn(&view, true, move || drawn(window_id, generation));
    }
    !matches!(was, Stage::Waiting | Stage::Picturing)
}

fn drawn(window_id: usize, generation: u64) {
    let tab = TABS.with_borrow_mut(|tabs| tabs.forget(window_id, generation));
    // The user can have left again before the page drew; that switch found the tab still here.
    if let Some(window) = tab.and_then(|tab| tab.picture).map(|picture| picture.window.clone())
        && native(&window).is_some_and(in_background)
    {
        schedule(&window);
    }
}

/// `show` for a window that is about to be visible: until the page has drawn, its picture covers it.
pub fn show_now(native: &NSWindow) {
    show(native);
    let Some(view) = web_view(native) else { return };
    TABS.with_borrow_mut(|tabs| {
        let Some(picture) = tabs.tabs.get_mut(&id(native)).and_then(|tab| tab.picture.as_mut()) else { return };
        if picture.cover.is_some() {
            return;
        }
        let Some(image) = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(&picture.jpeg)) else { return };
        unsafe {
            let layer: Option<Layer> = msg_send![&*view, layer];
            let (Some(layer), Some(class)) = (layer, AnyClass::get(c"CALayer")) else { return };
            let cover: Layer = msg_send![class, layer];
            let _: () = msg_send![&*cover, setFrame: view.bounds()];
            // kCALayerWidthSizable | kCALayerHeightSizable
            let _: () = msg_send![&*cover, setAutoresizingMask: 18u32];
            let _: () = msg_send![&*cover, setZPosition: 1.0f64];
            let _: () = msg_send![&*cover, setContents: &*image];
            let _: () = msg_send![&*layer, addSublayer: &*cover];
            picture.cover = Some(cover);
        }
    });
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

    fn hidden(tabs: &mut Tabs<()>, window: usize) -> u64 {
        let generation = tabs.wait(window).unwrap();
        for (from, to) in
            [(Stage::Waiting, Stage::Picturing), (Stage::Picturing, Stage::Hiding), (Stage::Hiding, Stage::Hidden)]
        {
            assert!(tabs.advance(window, generation, from, to));
        }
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
            assert!(!tabs.advance(1, generation, Stage::Picturing, Stage::Hiding));
            // The next switch away starts over, and the old picture cannot hide that round either.
            let next = tabs.wait(1).unwrap();
            assert!(tabs.advance(1, next, Stage::Waiting, Stage::Picturing));
            assert!(!tabs.advance(1, generation, Stage::Picturing, Stage::Hiding));
        }
    }

    #[test]
    fn a_tab_shown_while_its_page_hides_is_not_marked_hidden_afterwards() {
        let mut tabs = tabs();
        let generation = tabs.wait(1).unwrap();
        tabs.advance(1, generation, Stage::Waiting, Stage::Picturing);
        tabs.advance(1, generation, Stage::Picturing, Stage::Hiding);
        assert_eq!(tabs.show(1), Some((Stage::Hiding, generation)));
        assert!(!tabs.advance(1, generation, Stage::Hiding, Stage::Hidden));
        assert_eq!(tabs.show(1), Some((Stage::Showing, generation)));
    }

    #[test]
    fn a_shown_tab_keeps_its_picture_until_its_own_page_has_drawn() {
        let mut tabs = tabs();
        let old = hidden(&mut tabs, 1);
        tabs.show(1);
        // Left again before the page drew: this round waits for the frame, then a new one starts.
        assert_eq!(tabs.wait(1), None);
        assert!(tabs.forget(1, old).is_some());
        let new = hidden(&mut tabs, 1);
        tabs.forget(1, old);
        assert_eq!(tabs.show(1), Some((Stage::Hidden, new)));
    }
}
