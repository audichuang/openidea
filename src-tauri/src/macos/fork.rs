//! fork: the AppKit state the window-group layer needs (FORK.md, window groups): fullscreen
//! transition tracking, fullscreen Spaces, tab mates, the tab-join guard and Escape in fullscreen.

use super::*;
use objc2::runtime::ProtocolObject;
use objc2_foundation::{NSNotification, NSNotificationCenter};
use std::{collections::HashMap, time::Instant};

/// Why `members` outside `anchor`'s tab group cannot join it now. Moving a window between tab groups
/// while either is in a fullscreen transition makes `addTabbedWindow` (or the selection after it)
/// raise an Objective-C exception, which aborts the app; upstream's `DeferredJoins` misses a
/// second join that races one it deferred (FORK.md). Main thread only.
pub(super) fn tab_join_blocked(members: &[WebviewWindow], anchor: &WebviewWindow) -> Option<&'static str> {
    let anchor = native(anchor)?;
    let joining: Vec<_> =
        members.iter().filter_map(native).filter(|w| !std::ptr::eq(*w, anchor) && !same_group(anchor, w)).collect();
    ide_workspace::window_groups::tab_join_blocker(group_moving(anchor), joining.iter().map(|w| group_moving(w)))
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
pub(super) fn in_fullscreen_space(window: &NSWindow) -> bool {
    let fullscreen = |w: &NSWindow| w.styleMask().contains(NSWindowStyleMask::FullScreen);
    window.tabGroup().and_then(|g| g.selectedWindow()).map_or_else(|| fullscreen(window), |w| fullscreen(&w))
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
