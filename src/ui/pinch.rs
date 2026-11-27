//! Trackpad pinch-to-zoom.
//!
//! GPUI 0.2 drops AppKit magnify events, so we install an `NSEvent` local
//! monitor for them and forward each magnification delta over a channel. The
//! receiving end is awaited on GPUI's foreground executor, so nothing polls.

#![allow(unexpected_cfgs)] // objc 0.2 macros

use futures::channel::mpsc::{unbounded, UnboundedReceiver};

/// Install the monitor (once per process) and return the stream of
/// magnification deltas (e.g. `0.02` = 2% larger).
pub fn install() -> Option<UnboundedReceiver<f64>> {
    use std::sync::atomic::{AtomicBool, Ordering};
    static INSTALLED: AtomicBool = AtomicBool::new(false);
    if INSTALLED.swap(true, Ordering::SeqCst) {
        return None;
    }
    let (tx, rx) = unbounded();
    #[cfg(target_os = "macos")]
    unsafe {
        use block::ConcreteBlock;
        use objc::runtime::Object;
        use objc::{class, msg_send, sel, sel_impl};
        // NSEventTypeMagnify = 30
        const NS_EVENT_MASK_MAGNIFY: u64 = 1 << 30;
        let handler = ConcreteBlock::new(move |event: *mut Object| -> *mut Object {
            if !event.is_null() {
                let m: f64 = msg_send![event, magnification];
                let _ = tx.unbounded_send(m);
            }
            event
        })
        .copy();
        let monitor: *mut Object = msg_send![
            class!(NSEvent),
            addLocalMonitorForEventsMatchingMask: NS_EVENT_MASK_MAGNIFY
            handler: &*handler
        ];
        if !monitor.is_null() {
            let _: *mut Object = msg_send![monitor, retain];
        }
        // The monitor lives for the whole process.
        std::mem::forget(handler);
    }
    #[cfg(not(target_os = "macos"))]
    drop(tx);
    Some(rx)
}
