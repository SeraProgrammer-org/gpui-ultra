# How NSH does signals

References are to `longbridge/nsh` commit
`dbc33b50f59d4bad964216b72a26dbc540215f88`. NSH is **not** a dependency of
this project; we use its algorithm and Rust host design.

## The core graph

`crates/nsh-core/src/reactive.rs` (3,066 lines) implements a Solid 1.9
reactive scheduler generic over a `Host`:

```rust
pub unsafe trait Host: Copy + 'static {
    type Value;      // JS: qjs::JSValue; Rust: Option<Rc<dyn Any>>
    type Func;       // JS: callable;    Rust: Rc<dyn Compute>
    type Equals;     // comparison function
    type Cleanup;    // destructor / cleanup callback
    type Context;    // context frame (TypeId + value)
    type Data;       // host data stored in the graph
    unsafe fn graph<'a>(self) -> &'a mut Graph<Self>;
    // dup/free for values, funcs, equals, cleanups; call, same, truthy,
    // custom_changed, run_cleanup, free_cleanup, runaway
}
```

One `Graph<H>` handles both the QuickJS TSX runtime (`nsh-js/src/reactive.rs`)
and Rust components (`nsh-core/src/element/reactive.rs`). Nodes live in a
generation-counting arena with two-way source/observer edges and back-indices
so unlinking is a swap-remove. `DirtyState::{Clean, Stale, Pending}` and
Solid's `runUpdates` / update-queue / effect-queue scheduling give:

- **Fine-grained tracking:** `signal.get()` inside a computation registers a
  dependency edge; writing runs only dependent computations.
- **Equal writes skipped:** `signal(v)` requires `PartialEq`; `signal_with(v,
  Equals::Never)` notifies on every write.
- **Lazy cached memos (`computed`):** recompute only when a source changed,
  notify only when the result changed; diamond dependencies run once
  (`updated_at` round).
- **Two effect priorities:** `Kind::Effect` (render bindings, run first) and
  `Kind::UserEffect` (run after render effects of the round).
- **Batching:** `batch(f)` defers notification/effects to the end of `f`.
- **Owners and cleanups:** components, effects, branches of `when`, rows of
  `each` and list cells each create an owner; disposal unlinks nodes, runs
  cleanups, then frees values (so cleanups can still read signals).
- **Re-entrancy safety:** no `&mut Graph` is held across a call into host code
  (`call`, `same`, `custom_changed`, `run_cleanup`, `free`), which may write
  signals or dispose owners. Runaway loops hit `MAX_RUNS = 1_000_000` and call
  `Host::runaway`.
- **Context:** `provide_context` / `use_context` stored on owner frames, like
  React context but typed.

`crates/nsh-core/src/reactive/tests.rs` (2,320 lines) tests this graph on a
plain Rust host, including a re-entrant host that verifies no double frees.

## How it reaches the UI

`docs/dev/reactive-components.md` documents the model:

1. `Component::render(props, cx)` runs **once** under an owner. `setup`,
   `props_changed`, `notify` and the component's `render` loop are gone.
2. Signals and memos are `Copy` handles (index + generation), so closures and
   async blocks capture them cheaply.
3. Element setters accept `Reactive<T>` (`Static(T)` or `Bound(Rc<dyn Fn() -> T>)`).
   A binding is a `render_effect` that recomputes just that property and
   queues a `Patch` (`core/views.rs`) with the new value. The core applies
   the patch against the last applied value for that element part.
4. Structural changes (`when`, `each`) are still reconciled by key; layout,
   text and style diffs remain the core's. What disappears is
   `render_components`, `MAX_RENDERS`, `Expanded`, `reconcile_children` /
   `reconcile_node`, per-render handler tables, and reader scans: roughly a
   third of `core/components.rs`.

Measured tradeoff from `docs/dev/reactive-components.md`: a first mount of
200 `Button`s costs ~40% more core time (1.04 ms vs 0.75 ms; JS unchanged)
because of per-binding setup, while later updates cost only what changed.
A step in `Stepper` updates one text binding and, at a bound, one button's
opacity and `disabled` — instead of rebuilding and diffing the whole stepper.

## What we took, and what we deliberately did not

Taken (in `crates/gpui-signal`):
- `reactive.rs` and `reactive/tests.rs` verbatim except for one host type
  reference and one test-only `HashMap` import.
- The Rust host design (`host.rs`) and typed signal API (`signal.rs`), minus
  NSH's ambient engine state, `Kept` handles, `emits`, `Api` registry,
  `catch_error` boundaries and view-runtime plumbing.

Not taken:
- `nsh-js`, QuickJS, TSX, `Op` patch encoding, `Patch` application,
  `Expanded`/keyed reconciliation, NSH's element/theme/ambient system.
  GPUI already has its own element tree, layout engine (`taffy`) and scene
  renderer; our bindings will drive those instead.
