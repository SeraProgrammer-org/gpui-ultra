//! Fine-grained reactive signals for a GPUI fork.
//!
//! `gpui-signal` ports the reactive graph that NSH uses for both its TSX
//! runtime and its Rust components: Solid 1.9's scheduling (signals, cached
//! memos, render/user effects, owners, batching, untracked reads), with a
//! plain Rust host. It has no dependency on NSH or on GPUI, so it can live
//! inside `crates/gpui` or next to it as a companion crate.
//!
//! # Usage
//!
//! ```rust
//! use gpui_signal::{Runtime, batch, computed, effect, signal};
//!
//! let rt = Runtime::new();
//! let _entered = rt.enter();
//!
//! let count = signal(0);
//! let doubled = computed(move || count.get() * 2);
//! let seen = std::rc::Rc::new(std::cell::Cell::new(0));
//! let log = seen.clone();
//! effect(move || log.set(doubled.get()));
//! assert_eq!(seen.get(), 0);
//!
//! batch(|| {
//!     count.set(1);
//!     count.set(2);
//! });
//! assert_eq!(doubled.get(), 4);
//! assert_eq!(seen.get(), 4);
//! ```
//!
//! # Why this is faster than entity notifications
//!
//! GPUI's `Entity` + `cx.notify()` tells a whole view "something changed";
//! `Render::render` then builds a new element tree and diffs it against the
//! last frame. A signal tracks reads: a write runs only the memos and
//! effects that actually read it, and `batch` coalesces many writes into one
//! flush. Combined with GPUI's `WindowInvalidator` (see `gpui-ultra`), a
//! signal-driven view can invalidate just the affected subtree instead of
//! re-rendering its entire element tree.

pub mod host;
pub mod owner;
#[path = "reactive.rs"]
pub mod reactive;
pub mod signal;

pub use host::{Entered, Runtime};
pub use owner::{Owner, create_root};
pub use signal::{
    Memo, ReadSignal, Signal, SignalEquals, Stored, batch, cleanup, computed, computed_with,
    current_owner, effect, flush, provide_context, render_effect, signal, signal_with, stored,
    untracked, use_context,
};
