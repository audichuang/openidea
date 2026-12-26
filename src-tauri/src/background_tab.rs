//! Lets the page of a background project tab give its graphics memory back.
//!
//! WebKit keeps the layers of a page whose web view stays in a window, and detaching the view made
//! tabs come back blank. Instead the view leaves the visible part of its window for one more frame
//! after the switch, which frees the layers, and the page draws them again before the tab is shown.
//! The page itself notices nothing. When it cannot draw in time, a picture of it covers the web view
//! until it does. Main thread only.
use crate::macos::{set_window_occlusion_detection_enabled, web_view, webview_supports_prewarm};
use objc2::{
    AllocAnyThread, MainThreadMarker, msg_send,
    rc::Retained,
    runtime::{AnyClass, AnyObject},
    sel,
};
use objc2_app_kit::{
    NSBitmapImageFileType, NSBitmapImageRep, NSImage, NSView, NSWindow, NSWindowDidBecomeKeyNotification,
    NSWindowDidChangeOcclusionStateNotification, NSWindowOcclusionState, NSWindowWillCloseNotification,
};
use objc2_foundation::{NSData, NSDictionary, NSNotification, NSNotificationCenter, NSPoint};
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

    fn forget(&mut self, window: usize, generation: u64) {
        if self.tabs.get(&window).is_some_and(|tab| tab.generation == generation) {
            self.tabs.remove(&window);
        }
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
    jpeg: Retained<NSData>,
    cover: Option<Layer>,
}

impl Drop for Picture {
    fn drop(&mut self) {
        if let Some(cover) = self.cover.take() {
            let _: () = unsafe { msg_send![&*cover, removeFromSuperlayer] };
        }
    }
}

/// AppKit images carry no thread affinity once nobody else holds them.
struct Handoff<T>(T);
unsafe impl<T> Send for Handoff<T> {}

impl<T> Handoff<T> {
    fn into_inner(self) -> T {
        self.0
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

fn after_next_frame(view: &NSView, f: impl Fn() + 'static) {
    let block = block2::RcBlock::new(f);
    unsafe {
        let _: () = msg_send![view, _doAfterNextPresentationUpdate: &*block];
    }
}

/// Frees the layers of `window`, a tab of a group that shows another one, if it stays there.
pub fn schedule(window: &WebviewWindow, native: &NSWindow) {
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
    let Some(native) = crate::macos::native(window) else { return };
    let window_id = id(native);
    if !TABS.with_borrow_mut(|tabs| tabs.advance(window_id, generation, Stage::Waiting, Stage::Picturing)) {
        return;
    }
    let background = !native.occlusionState().contains(NSWindowOcclusionState::Visible)
        && native.attachedSheet().is_none()
        && native
            .tabGroup()
            .and_then(|group| group.selectedWindow())
            .is_some_and(|selected| !std::ptr::eq(Retained::as_ptr(&selected), native));
    let view = web_view(native).filter(|view| background && supported(view));
    let Some(view) = view else {
        TABS.with_borrow_mut(|tabs| tabs.forget(window_id, generation));
        return;
    };
    set_window_occlusion_detection_enabled(&view, false);
    let target = window.clone();
    let block = block2::RcBlock::new(move |image: *mut NSImage, _error: *mut AnyObject| {
        let bitmap = unsafe { image.as_ref() }.and_then(|image| {
            let image = unsafe { image.CGImageForProposedRect_context_hints(std::ptr::null_mut(), None, None) }?;
            Some(Handoff(NSBitmapImageRep::initWithCGImage(NSBitmapImageRep::alloc(), &image)))
        });
        let window = target.clone();
        tauri::async_runtime::spawn_blocking(move || {
            let jpeg = bitmap
                .and_then(|bitmap| unsafe {
                    let bitmap = bitmap.into_inner();
                    bitmap.representationUsingType_properties(NSBitmapImageFileType::JPEG, &NSDictionary::new())
                })
                .map(Handoff);
            let target = window.clone();
            let _ = window.run_on_main_thread(move || {
                move_out(&target, generation, jpeg.map(Handoff::into_inner));
            });
        });
    });
    let configuration: Option<&AnyObject> = None;
    unsafe {
        let _: () = msg_send![&*view, takeSnapshotWithConfiguration: configuration, completionHandler: &*block];
    }
}

fn move_out(window: &WebviewWindow, generation: u64, jpeg: Option<Retained<NSData>>) {
    let Some(native) = crate::macos::native(window) else { return };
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
            tab.picture = Some(Picture { jpeg, cover: None });
        }
    });
    set_in_window(&view, false);
    let hidden = view.clone();
    after_next_frame(&view, move || {
        if TABS.with_borrow_mut(|tabs| tabs.advance(window_id, generation, Stage::Hiding, Stage::Hidden)) {
            set_window_occlusion_detection_enabled(&hidden, true);
        }
    });
}

/// Has a page without layers draw again. Returns before it has.
pub fn show(native: &NSWindow) {
    let window_id = id(native);
    let Some((was, generation)) = TABS.with_borrow_mut(|tabs| tabs.show(window_id)) else { return };
    let Some(view) = web_view(native) else { return };
    if matches!(was, Stage::Picturing | Stage::Hiding) {
        set_window_occlusion_detection_enabled(&view, true);
    }
    if matches!(was, Stage::Hiding | Stage::Hidden) {
        set_in_window(&view, true);
        after_next_frame(&view, move || TABS.with_borrow_mut(|tabs| tabs.forget(window_id, generation)));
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
        let Some(image) = NSImage::initWithData(NSImage::alloc(), &picture.jpeg) else { return };
        unsafe {
            let layer: Option<Layer> = msg_send![&*view, layer];
            let (Some(layer), Some(class)) = (layer, AnyClass::get(c"CALayer")) else { return };
            let cover: Layer = msg_send![class, layer];
            let _: () = msg_send![&*cover, setFrame: view.bounds()];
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
        TABS.with_borrow_mut(|tabs| tabs.tabs.remove(&id(&window)));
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

fn noted_window(note: NonNull<NSNotification>) -> Option<Retained<NSWindow>> {
    MainThreadMarker::new()?;
    unsafe { note.as_ref() }.object()?.downcast::<NSWindow>().ok()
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
        assert!(tabs.tabs.contains_key(&1));
        tabs.forget(1, old);
        assert!(tabs.tabs.is_empty());
        let new = hidden(&mut tabs, 1);
        tabs.forget(1, old);
        assert_eq!(tabs.show(1), Some((Stage::Hidden, new)));
    }
}
