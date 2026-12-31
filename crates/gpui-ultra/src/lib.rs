//! Companions for using [`gpui_signal`] with GPUI 0.3.x without patching
//! GPUI internals first.
//!
//! This crate uses only public GPUI APIs. It stores a signal [`Runtime`] in
//! an `App` global, lets signal bindings queue `EntityId`s, and turns them
//! into `App::notify` calls when [`flush`] runs. That gets you computed
//! memoization and *selective* entity notifications today.
//!
//! For the full NSH-style win (fine-grained element updates with no
//! `Render::render` rebuild), follow [`docs/MIGRATION.md`] and wire the same
//! flush into `App::flush_effects` and `WindowInvalidator` in your fork.
//!
//! [`docs/MIGRATION.md`]: https://github.com/SeraProgrammer-org/gpui-ultra/blob/main/docs/MIGRATION.md

use std::cell::{Cell, RefCell};
use std::collections::HashSet;

use gpui::{App, Entity, EntityId, Global, ReadGlobal};
use gpui_signal::{Entered, Owner, Runtime, create_root, render_effect};

thread_local! {
    /// Entity ids invalidated by signal bindings during the current flush.
    static DIRTY_ENTITIES: RefCell<Vec<EntityId>> = const { RefCell::new(Vec::new()) };
}

/// The signal runtime, held in GPUI's global state (one per `App`).
pub struct SignalGlobal {
    runtime: Runtime,
}

impl Global for SignalGlobal {}

impl SignalGlobal {
    /// The underlying reactive runtime.
    pub fn runtime(&self) -> &Runtime {
        &self.runtime
    }
}

/// Installs [`SignalGlobal`] into `cx`. Idempotent.
///
/// Call once in `Application::run(|cx| { gpui_ultra::install(cx); ... })`.
pub fn install(cx: &mut App) {
    cx.default_global::<SignalGlobal>();
}

/// Enters the signal runtime on the current thread.
///
/// The returned guard restores the previous runtime (if any) on drop and
/// does not borrow `cx`, so `cx` remains usable while signals are read and
/// written. Entries nest.
///
/// # Panics
///
/// Panics if [`install`] has not been called.
pub fn enter(cx: &App) -> Entered {
    SignalGlobal::global(cx).runtime().enter()
}

/// Flushes queued signal updates and notifies every entity whose bindings
/// changed.
///
/// In a fork of GPUI this belongs at the top of the `App::flush_effects`
/// loop; with the unmodified crate, call it at the end of your update
/// handlers or use [`SignalAppExt::update_with_signals`].
pub fn flush(cx: &mut App) {
    let _entered = enter(cx);
    gpui_signal::flush();

    for (owner, message) in SignalGlobal::global(cx).runtime().take_failures() {
        // A fork should route this to GPUI's error/panic reporting.
        eprintln!("gpui-signal computation failed under {owner:?}: {message}");
    }

    let dirty = DIRTY_ENTITIES.with(|d| std::mem::take(&mut *d.borrow_mut()));
    let mut seen = HashSet::new();
    for id in dirty {
        if seen.insert(id) {
            cx.notify(id);
        }
    }
}

/// Extension methods for driving the signal runtime from an `App` update.
pub trait SignalAppExt {
    /// Runs `f` with the signal runtime entered, then flushes signal effects
    /// and delivers entity notifications before returning.
    fn update_with_signals<R>(&mut self, f: impl FnOnce(&mut App) -> R) -> R;

    /// Alias for [`flush`], for call-site clarity.
    fn flush_signals(&mut self);
}

impl SignalAppExt for App {
    fn update_with_signals<R>(&mut self, f: impl FnOnce(&mut App) -> R) -> R {
        let _entered = enter(self);
        let result = f(self);
        flush(self);
        result
    }

    fn flush_signals(&mut self) {
        flush(self);
    }
}

/// Binds signal reads to a GPUI entity's invalidation.
pub trait EntitySignalExt<T: 'static> {
    /// Runs `compute` now and again whenever any signal it reads changes.
    /// Each change calls `cx.notify()` on this entity, and therefore runs
    /// its `cx.observe` listeners and re-renders the views that read it.
    ///
    /// The returned [`Owner`] owns the binding: call [`Owner::dispose`] (or
    /// let the enclosing owner go) to unregister it.
    fn bind_signals(&self, cx: &mut App, compute: impl Fn() + 'static) -> Owner;
}

impl<T: 'static> EntitySignalExt<T> for Entity<T> {
    fn bind_signals(&self, cx: &mut App, compute: impl Fn() + 'static) -> Owner {
        let id = self.entity_id();
        let _entered = enter(cx);
        let (owner, ()) = create_root(move || {
            let first_run = Cell::new(true);
            render_effect(move || {
                compute();
                if first_run.replace(false) {
                    return;
                }
                DIRTY_ENTITIES.with(|dirty| dirty.borrow_mut().push(id));
            });
        });
        owner
    }
}
