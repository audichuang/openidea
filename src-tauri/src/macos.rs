//! macOS project tabs: native window tab groups behind the page's own tab bar.
use crate::background_tab::{self, Return};
use crate::windows::WindowsState;
use ide_core::{IdeError, IdeResult};
use objc2::{
    MainThreadMarker,
    rc::Retained,
    runtime::{AnyClass, AnyObject, Imp, ProtocolObject, Sel},
};
use objc2_app_kit::{NSApplication, NSView, NSWindow, NSWindowOcclusionState, NSWindowOrderingMode, NSWindowStyleMask};
use objc2_foundation::{NSNotification, NSNotificationCenter, NSObjectProtocol, NSOperationQueue};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    ffi::c_void,
    time::{Duration, Instant},
};
use tauri::{AppHandle, Manager, WebviewWindow};

/// WebKit frees a page's graphics 10 s and its caches 2 min after the page leaves its window.
const DETACH_BACKGROUND_TAB_AFTER: Duration = Duration::from_secs(30);

enum Background<V> {
    Pending(u64),
    Detached(V),
}

struct BackgroundTabs<V> {
    next: u64,
    tabs: HashMap<String, Background<V>>,
}

impl<V> Default for BackgroundTabs<V> {
    fn default() -> Self {
        Self { next: 0, tabs: HashMap::new() }
    }
}

impl<V> BackgroundTabs<V> {
    /// None when the label already has an entry: a repeated select must not restart the clock.
    fn schedule(&mut self, label: &str) -> Option<u64> {
        if self.tabs.contains_key(label) {
            return None;
        }
        self.next += 1;
        self.tabs.insert(label.to_string(), Background::Pending(self.next));
        Some(self.next)
    }

    fn due(&self, label: &str, generation: u64) -> bool {
        matches!(self.tabs.get(label), Some(Background::Pending(g)) if *g == generation)
    }

    fn detached(&mut self, label: &str, view: V) {
        self.tabs.insert(label.to_string(), Background::Detached(view));
    }

    fn cancel(&mut self, label: &str) {
        self.tabs.remove(label);
    }

    fn view(&self, label: &str) -> Option<&V> {
        match self.tabs.get(label) {
            Some(Background::Detached(view)) => Some(view),
            _ => None,
        }
    }

    /// Also cancels a pending detach.
    fn attach(&mut self, label: &str) -> Option<V> {
        match self.tabs.remove(label) {
            Some(Background::Detached(view)) => Some(view),
            _ => None,
        }
    }
}

struct DetachedView {
    view: Retained<NSView>,
    observers: Vec<Retained<ProtocolObject<dyn NSObjectProtocol>>>,
}

impl Drop for DetachedView {
    fn drop(&mut self) {
        for observer in &self.observers {
            unsafe { NSNotificationCenter::defaultCenter().removeObserver(observer.as_ref()) };
        }
    }
}

thread_local! {
    static BACKGROUND: RefCell<BackgroundTabs<DetachedView>> = RefCell::new(BackgroundTabs::default());
}

/// Runs `f` on the main thread before returning, so it takes effect before what the caller does next.
fn on_main<R: Send + 'static>(window: &WebviewWindow, f: impl FnOnce() -> R + Send + 'static) -> tauri::Result<R> {
    if MainThreadMarker::new().is_some() {
        return Ok(f());
    }
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    window.run_on_main_thread(move || {
        let _ = tx.send(f());
    })?;
    rx.recv().map_err(|_| tauri::Error::FailedToReceiveMessage)
}

/// Project tabs are native window tabs, so a group shares one frame and enters full screen as one
/// window, with the system's window buttons on whichever tab is shown. The tab bar is the page's
/// own; AppKit's is hidden, and windows never join a tab group on their own.
pub fn prepare_window_tabbing(mtm: MainThreadMarker) {
    NSWindow::setAllowsAutomaticWindowTabbing(false, mtm);
}

fn native(window: &WebviewWindow) -> Option<&'static NSWindow> {
    let pointer = window.ns_window().ok()?;
    Some(unsafe { &*pointer.cast::<NSWindow>() })
}

fn same_group(a: &NSWindow, b: &NSWindow) -> bool {
    match (a.tabGroup(), b.tabGroup()) {
        (Some(a), Some(b)) => Retained::as_ptr(&a) == Retained::as_ptr(&b),
        _ => false,
    }
}

fn schedule_detach(window: &WebviewWindow) {
    // The debug-only MCP bridge calls `with_webview` directly, which panics on a detached view.
    if cfg!(debug_assertions) {
        return;
    }
    let Some(generation) = BACKGROUND.with_borrow_mut(|tabs| tabs.schedule(window.label())) else { return };
    let target = window.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(DETACH_BACKGROUND_TAB_AFTER).await;
        let window = target.clone();
        let _ = window.run_on_main_thread(move || detach_if_background(&target, generation));
    });
}

fn detach_if_background(window: &WebviewWindow, generation: u64) {
    if !BACKGROUND.with_borrow(|tabs| tabs.due(window.label(), generation)) {
        return;
    }
    let Some(native) = native(window) else { return };
    // A visible window is never a background tab.
    if native.occlusionState().contains(NSWindowOcclusionState::Visible) {
        BACKGROUND.with_borrow_mut(|tabs| tabs.cancel(window.label()));
        return;
    }
    // An inactive app's full-screen group can be mid-transition, where AppKit has crashed (#6937): wait for activation.
    let inactive = MainThreadMarker::new().is_some_and(|mtm| !NSApplication::sharedApplication(mtm).isActive());
    if inactive && native.styleMask().contains(NSWindowStyleMask::FullScreen) {
        BACKGROUND.with_borrow_mut(|tabs| tabs.cancel(window.label()));
        schedule_detach(window);
        return;
    }
    let view = (|| {
        let group = native.tabGroup()?;
        let selected = group.selectedWindow()?;
        let background = group.windows().count() > 1
            && !std::ptr::eq(Retained::as_ptr(&selected), native)
            && native.attachedSheet().is_none();
        background.then(|| background_tab::web_view(native)).flatten()
    })();
    let Some(view) = view else {
        BACKGROUND.with_borrow_mut(|tabs| tabs.cancel(window.label()));
        return;
    };
    view.removeFromSuperview();
    let target = window.clone();
    let observers = background_tab::on_return(native, move |why| {
        attach_for(&target, if why == Return::Key { "key" } else { "visible" }, true)
    });
    BACKGROUND.with_borrow_mut(|tabs| tabs.detached(window.label(), DetachedView { view, observers }));
}

/// Puts a detached web view back and cancels a pending detach.
pub fn attach(window: &WebviewWindow) {
    attach_for(window, "select", false);
}

fn attach_for(window: &WebviewWindow, reason: &str, from_observer: bool) {
    let Some(detached) = BACKGROUND.with_borrow_mut(|tabs| tabs.attach(window.label())) else {
        return;
    };
    if let Some(native) = native(window) {
        background_tab::put_back(native, &detached.view);
        tracing::debug!(label = window.label(), reason, "re-attached background tab web view");
    }
    if from_observer {
        // Dropping removes the observer whose block is running; wait until the post returns.
        let detached = Cell::new(Some(detached));
        let block = block2::RcBlock::new(move || drop(detached.take()));
        unsafe { NSOperationQueue::mainQueue().addOperationWithBlock(&block) };
    }
}

/// Calls `f` on the main thread with the window's `WKWebView`, attached or not.
/// tauri's webview size/position APIs (`core:webview:default` grants `webview_size`/`webview_position`) unwrap
/// `superview()` in wry and are not safe while a tab is detached.
pub fn with_web_view(window: &WebviewWindow, f: impl FnOnce(*mut c_void) + Send + 'static) -> tauri::Result<()> {
    let target = window.clone();
    window.run_on_main_thread(move || {
        // On the main thread tauri handles with_webview synchronously, so the tab cannot be detached between
        // the check and the call; wry's with_webview panics on a windowless view.
        let detached = BACKGROUND.with_borrow(|tabs| tabs.view(target.label()).map(|d| Retained::as_ptr(&d.view)));
        match detached {
            Some(view) => f(view as *mut c_void),
            None => {
                #[allow(clippy::disallowed_methods)]
                let _ = target.with_webview(move |w| f(w.inner()));
            }
        }
    })
}

pub fn forget_background(label: &str) {
    BACKGROUND.with_borrow_mut(|tabs| tabs.cancel(label));
}

/// Why `members` outside `anchor`'s tab group cannot join it now. Moving a window between tab groups
/// while either is in a fullscreen transition, or the window is in a fullscreen Space of its own,
/// makes `addTabbedWindow` raise an Objective-C exception, which aborts the app. Main thread only.
fn tab_join_blocked(members: &[WebviewWindow], anchor: &WebviewWindow) -> Option<&'static str> {
    let anchor = native(anchor)?;
    let joining: Vec<_> =
        members.iter().filter_map(native).filter(|w| !std::ptr::eq(*w, anchor) && !same_group(anchor, w)).collect();
    ide_workspace::window_groups::tab_join_blocker(
        group_moving(anchor),
        joining.iter().map(|w| (in_fullscreen_space(w), group_moving(w))),
    )
}

/// Waits until `members` can join `anchor`'s tab group (see [`tab_join_blocked`]), at most
/// [`TRANSITION_WAIT`]; on the main thread, where transitions progress, it cannot wait.
pub fn wait_until_tabbable(members: Vec<WebviewWindow>, anchor: &WebviewWindow) -> IdeResult<()> {
    let deadline = Instant::now() + TRANSITION_WAIT;
    loop {
        let (joining, target) = (members.clone(), anchor.clone());
        let blocked = on_main(anchor, move || tab_join_blocked(&joining, &target))
            .map_err(|e| IdeError::internal(e.to_string()))?;
        match blocked {
            None => return Ok(()),
            Some(why) if MainThreadMarker::new().is_some() || Instant::now() >= deadline => {
                return Err(IdeError::invalid(why));
            }
            Some(_) => std::thread::sleep(Duration::from_millis(100)),
        }
    }
}

/// Adds `members` to the existing anchor's native tab group and shows `selected`; refused while a
/// member cannot join it ([`tab_join_blocked`]).
pub fn sync_tab_group(members: Vec<WebviewWindow>, anchor: &WebviewWindow, selected: &WebviewWindow) -> IdeResult<()> {
    let anchor = anchor.clone();
    let target = selected.clone();
    on_main(selected, move || {
        if let Some(why) = tab_join_blocked(&members, &anchor) {
            return Err(IdeError::invalid(why));
        }
        let Some(shown) = native(&target) else { return Ok(()) };
        let Some(anchor_window) = native(&anchor) else { return Ok(()) };
        // A tab joining a fullscreen group makes AppKit size every hidden tab to the screen. tao takes
        // a tab that enters full screen at that size for a zoomed window and zooms it once the group
        // leaves full screen, so the group came back filling the screen: keep their windowed frames.
        let windowed: Vec<_> = if in_fullscreen_space(anchor_window) {
            members
                .iter()
                .filter_map(native)
                .filter(|w| !w.styleMask().contains(NSWindowStyleMask::FullScreen))
                .map(|w| (w, w.frame()))
                .collect()
        } else {
            Vec::new()
        };
        // Joining into a new tab's desktop window would take the existing group out of full screen.
        for member in members.iter().filter(|m| m.label() != anchor.label()) {
            if let Some(window) = native(member)
                && !same_group(anchor_window, window)
            {
                anchor_window.addTabbedWindow_ordered(window, NSWindowOrderingMode::Above);
            }
        }
        for (window, frame) in windowed {
            window.setFrame_display(frame, false);
        }
        attach(&target);
        if let Some(group) = shown.tabGroup() {
            group.setSelectedWindow(Some(shown));
        }
        shown.makeKeyAndOrderFront(None);
        for member in &members {
            if member.label() != target.label() {
                schedule_detach(member);
            }
            if let Some(window) = native(member) {
                hide_tab_bar(window);
            }
        }
        Ok(())
    })
    .map_err(|e| IdeError::internal(e.to_string()))?
}

pub fn fullscreen_in_background(window: &WebviewWindow) -> bool {
    let target = window.clone();
    on_main(window, move || {
        let active =
            MainThreadMarker::new().is_some_and(|mtm| objc2_app_kit::NSApplication::sharedApplication(mtm).isActive());
        !active && native(&target).is_some_and(|w| w.styleMask().contains(objc2_app_kit::NSWindowStyleMask::FullScreen))
    })
    .unwrap_or(false)
}

/// Takes `window` out of its tab group into a window of its own; in full screen, a Space of its own.
pub fn move_tab_to_new_window(window: &WebviewWindow) -> tauri::Result<()> {
    let target = window.clone();
    on_main(window, move || {
        let Some(native) = native(&target) else { return };
        attach(&target);
        if native.tabbedWindows().is_some_and(|tabs| tabs.count() > 1) {
            native.moveTabToNewWindow(None);
        }
        hide_tab_bar(native);
    })
}

/// Hides `windows` together in a single main-thread turn so a closing window or tab group
/// disappears at once instead of flipping through remaining tabs while webviews tear down.
/// Native fullscreen windows are left for AppKit's own Space close transition.
pub fn hide_windows(windows: Vec<WebviewWindow>) {
    if windows.is_empty() {
        return;
    }
    let first = windows[0].clone();
    let _ = on_main(&first, move || {
        for window in &windows {
            if window.is_fullscreen().unwrap_or(false) {
                continue;
            }
            if let Some(native) = native(window) {
                native.orderOut(None);
            }
        }
    });
}

fn has_tab_bar(view: &objc2_app_kit::NSView) -> bool {
    let class = view.class().name().to_string_lossy();
    class.contains("TabBar") || view.subviews().iter().any(|v| has_tab_bar(&v))
}

/// Hides AppKit's tab bar, which a window shows while its group has more than one tab. It moves to
/// whichever tab is shown and comes back when the group changes, so this runs after each change.
pub fn hide_tab_bar(window: &NSWindow) {
    for accessory in window.titlebarAccessoryViewControllers().iter() {
        if !accessory.isHidden() && has_tab_bar(&accessory.view()) {
            accessory.setHidden(true);
        }
    }
}

/// Fullscreen transitions by `NSWindow` address: when the last one started, and when it ended
/// (`None` while running). AppKit animates them with a snapshot window, so neither the window's
/// frame nor its fullscreen style shows one in progress; only the will/did notifications do.
#[derive(Clone, Copy)]
struct Transition {
    started: std::time::Instant,
    ended: Option<std::time::Instant>,
}

thread_local! {
    static TRANSITIONS: RefCell<HashMap<usize, Transition>> = RefCell::default();
    static TRANSITION_OBSERVERS: RefCell<Vec<Retained<ProtocolObject<dyn NSObjectProtocol>>>> =
        const { RefCell::new(Vec::new()) };
}

/// After a transition has ended AppKit still settles the window (moving a tab out of a group in
/// `DidExitFullScreen` raises NSInternalInconsistencyException). A transition still running after
/// `STUCK` is taken as over: its window may have closed without an end notification.
const SETTLE: Duration = Duration::from_millis(300);
const STUCK: Duration = Duration::from_secs(5);
/// Longest a window counts as in a fullscreen transition (`in_fullscreen_transition`).
pub const TRANSITION_WAIT: Duration = STUCK.saturating_add(SETTLE);

/// Starts tracking every window's fullscreen transitions (main thread, once at startup).
pub fn observe_fullscreen_transitions(_mtm: MainThreadMarker) {
    let names = unsafe {
        [
            (objc2_app_kit::NSWindowWillEnterFullScreenNotification, false),
            (objc2_app_kit::NSWindowDidEnterFullScreenNotification, true),
            (objc2_app_kit::NSWindowWillExitFullScreenNotification, false),
            (objc2_app_kit::NSWindowDidExitFullScreenNotification, true),
        ]
    };
    for (name, ends) in names {
        let block = block2::RcBlock::new(move |notification: std::ptr::NonNull<NSNotification>| {
            let Some(window) = (unsafe { notification.as_ref() }).object() else { return };
            let key = Retained::as_ptr(&window) as usize;
            let now = std::time::Instant::now();
            TRANSITIONS.with_borrow_mut(|transitions| {
                if ends {
                    let started = transitions.get(&key).map_or(now, |t| t.started);
                    transitions.insert(key, Transition { started, ended: Some(now) });
                } else {
                    transitions.insert(key, Transition { started: now, ended: None });
                }
            });
        });
        let observer = unsafe {
            NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
                Some(name),
                None,
                None,
                &block,
            )
        };
        TRANSITION_OBSERVERS.with_borrow_mut(|observers| observers.push(observer));
    }
}

fn in_fullscreen_transition(window: &NSWindow) -> bool {
    let key = window as *const NSWindow as usize;
    TRANSITIONS.with_borrow(|transitions| match transitions.get(&key) {
        Some(Transition { ended: Some(ended), .. }) => ended.elapsed() < SETTLE,
        Some(Transition { started, ended: None }) => started.elapsed() < STUCK,
        None => false,
    })
}

/// Whether `window` is entering or leaving fullscreen.
pub fn fullscreen_transition(window: &WebviewWindow) -> bool {
    let target = window.clone();
    on_main(window, move || native(&target).is_some_and(in_fullscreen_transition)).unwrap_or(false)
}

/// Whether `window`, or the tab its group shows, is entering or leaving fullscreen. Main thread
/// only.
pub fn group_in_fullscreen_transition(window: &WebviewWindow) -> bool {
    native(window).is_some_and(group_moving)
}

fn group_moving(window: &NSWindow) -> bool {
    in_fullscreen_transition(window)
        || window.tabGroup().and_then(|g| g.selectedWindow()).is_some_and(|w| in_fullscreen_transition(&w))
}

/// Whether `window` is the tab its native tab group shows. Main thread only.
pub fn shown_tab(window: &WebviewWindow) -> bool {
    native(window).is_some_and(|native| {
        native.tabGroup().and_then(|g| g.selectedWindow()).is_some_and(|w| std::ptr::eq(&*w, native))
    })
}

/// The labels of the other windows in `window`'s tab group. Main thread only.
pub fn tab_mates(app: &AppHandle, window: &WebviewWindow) -> Vec<String> {
    let Some(group) = native(window).and_then(|native| native.tabGroup()) else { return Vec::new() };
    let tabs = group.windows();
    app.webview_windows()
        .into_values()
        .filter(|w| w.label() != window.label())
        .filter(|w| native(w).is_some_and(|n| tabs.iter().any(|t| std::ptr::eq(&*t, n))))
        .map(|w| w.label().to_owned())
        .collect()
}

/// A tab shares its group's Space, which the selected tab's fullscreen style tells: a hidden tab
/// that has been shown keeps that style after the group shows another tab, even out of full screen.
fn in_fullscreen_space(window: &NSWindow) -> bool {
    let fullscreen = |w: &NSWindow| w.styleMask().contains(NSWindowStyleMask::FullScreen);
    window.tabGroup().and_then(|g| g.selectedWindow()).map_or_else(|| fullscreen(window), |w| fullscreen(&w))
}

/// Which of `windows` are the shown tab (or a window on its own) of a fullscreen Space: the ones
/// whose fullscreen `set_fullscreen(false)` ends. From any thread.
pub fn shown_in_fullscreen(windows: Vec<WebviewWindow>) -> Vec<bool> {
    let Some(first) = windows.first().cloned() else { return Vec::new() };
    let count = windows.len();
    on_main(&first, move || windows.iter().map(|w| in_fullscreen(w) && shown_tab(w)).collect())
        .unwrap_or_else(|_| vec![false; count])
}

/// Whether `window` is in a fullscreen Space, itself or as a tab of a fullscreen group. Main
/// thread only.
pub fn in_fullscreen(window: &WebviewWindow) -> bool {
    native(window).is_some_and(in_fullscreen_space)
}

/// Which of `windows` are in a fullscreen Space (see [`in_fullscreen`]), from any thread.
pub fn in_fullscreen_any_thread(windows: Vec<WebviewWindow>) -> Vec<bool> {
    let Some(first) = windows.first().cloned() else { return Vec::new() };
    let count = windows.len();
    on_main(&first, move || windows.iter().map(in_fullscreen).collect()).unwrap_or_else(|_| vec![false; count])
}

type ShouldTerminate = unsafe extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject) -> usize;

/// `NSApplicationTerminateReply`.
const TERMINATE_CANCEL: usize = 0;
const TERMINATE_NOW: usize = 1;

/// The Dock's Quit, the system's app menu and a logout ask the application delegate whether it
/// may terminate; tao's delegate doesn't answer, so AppKit terminated at once, past the exit,
/// running-process and unsaved-changes prompts. Answer it: cancel, and quit like Cmd+Q does.
pub fn intercept_system_quit(app: &AppHandle) {
    let _ = APP.set(app.clone());
    let Some(mtm) = MainThreadMarker::new() else { return };
    let application = objc2_app_kit::NSApplication::sharedApplication(mtm);
    unsafe {
        let delegate: *mut AnyObject = objc2::msg_send![&*application, delegate];
        if delegate.is_null() {
            return;
        }
        let class = objc2::ffi::object_getClass(delegate.cast()) as *mut AnyClass;
        let imp: Imp = std::mem::transmute(should_terminate as ShouldTerminate);
        let added = objc2::ffi::class_addMethod(class, objc2::sel!(applicationShouldTerminate:), imp, c"Q@:@".as_ptr());
        if !added.as_bool() {
            tracing::warn!("could not handle applicationShouldTerminate:");
        }
    }
}

unsafe extern "C-unwind" fn should_terminate(_this: *mut AnyObject, _selector: Sel, _sender: *mut AnyObject) -> usize {
    let Some(app) = APP.get() else { return TERMINATE_NOW };
    // Our own quit exits through the event loop; a system quit during it goes ahead.
    if app.try_state::<WindowsState>().is_none_or(|w| w.quitting()) {
        return TERMINATE_NOW;
    }
    crate::dispatch_menu_action(app, "app.quit");
    TERMINATE_CANCEL
}

static APP: std::sync::OnceLock<AppHandle> = std::sync::OnceLock::new();

/// Escape that reaches the window itself (its own first responder: no click in the page yet after
/// entering full screen) arrives as `cancelOperation:`, on which NSWindow leaves full screen. The
/// IDE's windows answer it with nothing; View › Appearance › Toggle Full Screen (⌃⌘F) leaves it.
/// Escape the page leaves unhandled is kept by `fullscreenEscape.ts`.
pub fn keep_full_screen_on_escape() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| unsafe {
        let Some(class) = AnyClass::get(c"TaoWindow") else {
            tracing::warn!("no TaoWindow class: Escape leaves full screen");
            return;
        };
        let imp: Imp = std::mem::transmute(ignore_cancel_operation as CancelOperation);
        let class = class as *const AnyClass as *mut AnyClass;
        let added = objc2::ffi::class_addMethod(class, objc2::sel!(cancelOperation:), imp, c"v@:@".as_ptr());
        if !added.as_bool() {
            tracing::warn!("could not handle cancelOperation:");
        }
    });
}

type CancelOperation = unsafe extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject);

unsafe extern "C-unwind" fn ignore_cancel_operation(_this: *mut AnyObject, _selector: Sel, _sender: *mut AnyObject) {}

/// Whether AppKit is handling a key press right now. A menu item performed at this point
/// was chosen by its key equivalent: a click, arrow keys plus Return and accessibility
/// presses all run with a non-key current event.
pub fn handling_key_press() -> bool {
    let Some(mtm) = MainThreadMarker::new() else { return false };
    objc2_app_kit::NSApplication::sharedApplication(mtm)
        .currentEvent()
        .is_some_and(|event| event.r#type() == objc2_app_kit::NSEventType::KeyDown)
}

/// Native dialogs block the workbench even when their menu event no longer carries a key press.
pub fn native_modal_open() -> bool {
    let Some(mtm) = MainThreadMarker::new() else { return false };
    let application = objc2_app_kit::NSApplication::sharedApplication(mtm);
    application.modalWindow().is_some() || application.windows().iter().any(|window| window.attachedSheet().is_some())
}

#[cfg(test)]
mod tests {
    use super::BackgroundTabs;

    #[test]
    fn repeated_schedule_keeps_the_first_generation() {
        let mut tabs = BackgroundTabs::<u32>::default();
        let first = tabs.schedule("a").unwrap();
        assert_eq!(tabs.schedule("a"), None);
        assert!(tabs.due("a", first));
    }

    #[test]
    fn attach_cancels_a_pending_detach() {
        let mut tabs = BackgroundTabs::<u32>::default();
        let generation = tabs.schedule("a").unwrap();
        assert_eq!(tabs.attach("a"), None);
        assert!(!tabs.due("a", generation));
    }

    #[test]
    fn stale_generation_is_not_due_after_reschedule() {
        let mut tabs = BackgroundTabs::<u32>::default();
        let stale = tabs.schedule("a").unwrap();
        tabs.attach("a");
        let fresh = tabs.schedule("a").unwrap();
        assert_ne!(stale, fresh);
        assert!(!tabs.due("a", stale));
        assert!(tabs.due("a", fresh));
    }

    #[test]
    fn view_is_only_there_while_detached() {
        let mut tabs = BackgroundTabs::<&'static str>::default();
        tabs.schedule("a").unwrap();
        assert_eq!(tabs.view("a"), None);
        tabs.detached("a", "view");
        assert_eq!(tabs.view("a"), Some(&"view"));
        tabs.attach("a");
        assert_eq!(tabs.view("a"), None);
    }

    #[test]
    fn attach_returns_the_detached_view_once() {
        let mut tabs = BackgroundTabs::<&'static str>::default();
        let generation = tabs.schedule("a").unwrap();
        tabs.detached("a", "view");
        assert!(!tabs.due("a", generation));
        assert_eq!(tabs.attach("a"), Some("view"));
        assert_eq!(tabs.attach("a"), None);
    }
}
