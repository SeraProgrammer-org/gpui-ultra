# Migrating signals into your GPUI fork

Branch target: `zed-industries/gpui` @ `17109f07a5a7f75b484de73404341b40497c957a`
(0.3.0). Each phase should build and pass `cargo test -p gpui` on its own,
following NSH's "one step per PR, no long-term second way" rule
(`docs/dev/reactive-components.md`).

## Phase 0 — Put the crate in the workspace

Copy `crates/gpui-signal` into your fork's `crates/` (or add it as a git
subtree/path dependency) and add to the root `Cargo.toml`:

```toml
[workspace]
members = [ /* ... */, "crates/gpui-signal" ]

[workspace.dependencies]
gpui_signal = { path = "crates/gpui-signal" }
```

Run `cargo test -p gpui-signal`. This validates the graph algorithm and the
Rust host before touching GPUI.

## Phase 1 — A signal runtime on `App`

Add to `crates/gpui/src/app.rs`:

```rust
use gpui_signal::Runtime as SignalRuntime;

pub struct App {
    /* ... */
    signal_runtime: Box<SignalRuntime>, // Box: entered pointer survives App moves
}
```

Initialize it in `App::new` (`app.rs:581`), enter it at the start of
`App::update` / `App::read` (or once on the app's foreground thread), and
expose:

```rust
impl App {
    /// Enter this app's reactive graph on the current thread.
    pub fn enter_signals(&self) -> gpui_signal::Entered {
        self.signal_runtime.enter()
    }

    /// Create a signal owned by the current reactive owner.
    pub fn signal<T: PartialEq + 'static>(&mut self, value: T) -> gpui_signal::Signal<T> {
        let _entered = self.enter_signals();
        gpui_signal::signal(value)
    }
}
```

Because `Runtime` boxes its `UnsafeCell<Graph>`, the thread-local pointer
returned by `enter()` stays valid even when `App` moves — the same reason
`App::element_arena` is boxed (`app.rs:993`).

Add to `Effect` (`app.rs:3564`) and `flush_effects` (`app.rs:2394`):

```rust
pub(crate) enum Effect {
    /* ... */
    SignalInvalidate { emitter: EntityId },
}

fn flush_effects(&mut self) {
    // ... at the start of the loop:
    {
        let _entered = self.signal_runtime.enter();
        gpui_signal::flush();
        for (owner, message) in self.signal_runtime.take_failures() {
            log::error!("signal computation failed under {owner:?}: {message}");
        }
        debug_assert!(!self.signal_runtime.take_runaway());
    }
    // existing release_dropped_entities / pending_effects loop
}
```

Note the ordering: flush signal effects **before** `release_dropped_entities`
and `Effect::Notify` so observers and draws see up-to-date signal values.

## Phase 2 — Bind signals to `WindowInvalidator`

Expose a low-level API in `crates/gpui/src/app/context.rs`:

```rust
impl<'a, T: 'static> Context<'a, T> {
    /// Run `compute` now and whenever a signal it reads changes.
    /// Changed views are invalidated through GPUI's window invalidator.
    pub fn bind_signals(&mut self, compute: impl Fn() + 'static) -> gpui_signal::Owner {
        let id = self.entity_state.entity_id;
        let queue = self.app.signal_invalidations.clone(); // Rc<RefCell<Vec<EntityId>>>
        let _entered = self.app.enter_signals();
        let (owner, ()) = gpui_signal::create_root(move || {
            let first = std::cell::Cell::new(true);
            gpui_signal::render_effect(move || {
                compute();
                if !first.replace(false) {
                    queue.borrow_mut().push(id);
                }
            });
        });
        owner
    }
}
```

`flush_effects` drains `signal_invalidations` and calls
`WindowInvalidator::invalidate_view` for the windows in
`window_invalidators_by_entity[id]` **without** pushing `Effect::Notify` to
`observers` — or pushes `Effect::SignalInvalidate` which only runs
`invalidate_view`, not `apply_notify_effect`. That keeps `cx.observe` for
imperative notifications and avoids running observer callbacks on every
signal tick.

Add owner disposal to `release_dropped_entities` (`app.rs:2458`) so a view's
signals and effects die with the entity.

Gate: existing GPUI tests unchanged, plus new tests that a signal write
invalidates only views that read it, and that disposal stops effects.

## Phase 3 — Fine-grained element bindings

Add `Reactive<T>` (`Static(T)` | `Bound(Rc<dyn Fn() -> T>)`) and an
`IntoReactive<T>` trait to `crates/gpui/src/element.rs` / `styled.rs`, the
same shape as NSH's `element/reactive.rs`. Element builders accept both:

```rust
div()
    .child(reactive_text(move || format!("{}", count.get())))
    .style_when(move || disabled.get(), |s| s.opacity(0.4))
```

A bound property installs a `render_effect` owned by the element's state
(created via `window.use_keyed_state`, `window.rs:4898`). When the signal
changes, the effect updates just that element's cached property and calls
`WindowInvalidator::invalidate_view`, bypassing `Render::render` for that
subtree. Structural children (`when`, `each`) keep using GPUI's element tree
and keyed reconciliation.

What can eventually be removed from the reactive rendering path (mirroring
NSH's list): per-frame `Render::render` re-execution for bound views,
rebuilding unchanged `Div`/style chains, and the corresponding reconciler
work. Keep `Render::render` as the entry point for initial mount and for
views that opt out of bindings.

## Phase 4 — App migrations and benchmarks

1. Convert the ticking/large views first (status bar, notification list,
   progress, text input) to signals; leave event-driven `cx.notify()` code
   alone.
2. Remove the `notify()` calls that only existed to push derived values into
   child views; replace with `computed`.
3. Run [docs/BENCHMARKING.md](BENCHMARKING.md) workloads before and after.
4. Only then consider deprecating coarse `cx.notify()` in app code.

## Companion crate vs in-tree

If you want to try the API before patching GPUI internals, depend on
`crates/gpui-ultra` in your app today (uses only public GPUI APIs, see
`crates/gpui-ultra/examples/counter.rs`), then move its `SignalGlobal` into
`App` in Phase 1. The signal API in `crates/gpui-signal` stays identical
across both steps.
