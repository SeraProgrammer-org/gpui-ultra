# Architecture: signals inside a GPUI fork

## Answer to the design question

Yes — you can add NSH-style signals to GPUI, and you should **not** delete
GPUI's `Entity` system. Split "GPUI's state management" into three layers:

1. **Storage & identity** — `Entity<T>`, `EntityMap`, `WeakEntity<T>`,
   `Window`, `FocusHandle`, `Global`, `App`. **Keep.** This is the ownership
   graph of the entire framework; signals do not replace it.
2. **Change propagation** — `cx.notify()`, `cx.emit()`, `Effect::Notify` /
   `Effect::Emit`, `SubscriberSet`, `WindowInvalidator::invalidate_view`.
   **Keep for imperative APIs; add a parallel reactive path for signals.**
   Signal writes must not implicitly fire `cx.observe` callbacks.
3. **UI update granularity** — `Render::render` rebuilding an element tree
   and diffing it on every view invalidation. **This is what you replace
   incrementally** with fine-grained bindings, like NSH's `Patch`/`Op` model.

The result is `Entity` as the *owner and handle*, signals as the *reactive
state*, and `WindowInvalidator` as the *invalidation sink*.

```
 event / async / timer
          │
          ▼
   signal.set(v)  ──► Graph<Host> (Solid 1.9 scheduler)
                        │   equality check: skip equal writes
                        │   batch: coalesce writes
                        ▼
           render_effect / computed (only readers of v)
                        │
            ┌───────────┴────────────┐
            ▼                        ▼
  Element binding patch     App::notify / WindowInvalidator
  (fork phase 3: no          (companion crate + fork phase 1-2:
   Render::render rebuild)    invalidate the owning view/entity)
```

## Two ways to adopt

### A. Companion crate (works with stock GPUI 0.3.x)

`crates/gpui-ultra` stores `gpui_signal::Runtime` in an `App` global. A
`bind_signals` call creates a `render_effect` that queues the owning
`EntityId`; `flush(cx)` drains the queue into `cx.notify(id)`. You get:

- `computed` memoization and automatic dedup of unchanged derived values;
- explicit, typed dependency subscriptions instead of manual `notify()`;
- `batch` coalescing;
- owner-scoped cleanup tied to a view's lifetime.

You still pay for `Render::render` on each invalidation. Good for migrating
state logic first and for validating the API in real apps.

### B. Fork integration (the real performance win)

Put `gpui-signal` inside `crates/gpui` (or as a workspace crate) and wire it
into `App` and `Window`:

1. `App` owns a signal `Runtime`, entered for the lifetime of the app's
   foreground thread (or entered around `App::update` / `draw`).
2. `App::flush_effects` calls `flush_signals()` first. Bindings that changed
   either queue `Effect::SignalInvalidate { entity, ... }` or call
   `WindowInvalidator::invalidate_view` directly, reusing GPUI's existing
   `dirty_views` + `tracked_entities` machinery.
3. Add reactive element setters (`Reactive<T>` = `Static(T)` | `Bound(...)`)
   that install a `render_effect` per element property. When the signal
   changes, the effect updates just that element's slot (text, style,
   `visible`, `disabled`, etc.) and marks the window dirty, **without**
   re-running `Render::render` or rebuilding the child element tree.
4. Structural reactivity (`when`, `each`/list rows) stays with GPUI's
   `Element` tree and keyed reconciliation for now — exactly as in NSH.
5. Tie signal owners to entity/view release (`cx.on_release` →
   `Owner::dispose`), so effects, tasks and signals die with the view.

## Correctness constraints

- **Single thread / `!Send`:** GPUI's `App` is thread-affine, as is nsh's
  engine thread. `Runtime` uses a thread-local entered-graph pointer; keep
  signals on the app thread, and hop back via `cx.spawn` / `AsyncApp` before
  writing them from background work.
- **No `&mut Graph` across host code:** writing a signal can run user
  closures that read/write other signals or dispose owners. The vendored
  graph is designed around short borrows and generation-checked handles;
  our `host.rs` and `signal.rs` preserve that discipline.
- **Never read or write `Entity<T>` re-entrantly:** GPUI leases the entity
  during `update`, so a signal effect must not call `entity.update` on an
  entity currently being updated. Queue invalidations (`EntityId`) and apply
  them at flush time, as `gpui_ultra::flush` does.
- **Effects must not run mid-draw:** `WindowInvalidator::invalidate_view`
  already has `DrawPhase` gating to avoid mutating the tree while painting.
  Flush signal updates *before* `draw_inner`, not from inside `paint`.
- **Equal writes skipped:** `signal(v)` requires `PartialEq`; use
  `signal_with(v, SignalEquals::Never)` for `&mut`-style in-place state.
  Never create a new `String`/`Vec` on every event if you expect equality to
  suppress work.
- **Owner lifetime:** keep the `Owner` of a view's signal root in the view
  struct and dispose it on release (`Owner::dispose` / `dispose_with`), or
  leaks of effects and closures will accumulate.
- **Runaway loops / panics in computations:** the graph catches computation
  panics into `RuntimeData::failures` and caps runs at `MAX_RUNS`. Drain
  `Runtime::take_failures()` and `take_runaway()` every flush and route them
  to GPUI's error handling instead of swallowing them.

## Expected performance profile

NSH's own measurements (`docs/dev/reactive-components.md`, commit
`dbc33b50`): first mount of 200 `Button`s costs ~40% more core time
(1.04 ms vs 0.75 ms) due to binding setup, while subsequent updates cost
only the changed bindings. For GPUI expect the same shape:

- **Better:** large views with small, frequent changes (ticking clocks,
  progress bars, text inputs, live feeds, big forms, virtualized list rows),
  many derived values that rarely change, and deeply nested views where a
  `notify` currently re-renders the ancestor chain.
- **Roughly equal or slightly worse:** one-shot renders and whole-view
  replacements, where building bindings costs more than one tree diff.
- **Memory:** two-way graph edges per dependency plus `Rc<dyn Any>` values;
  bounded by owners and cleaned up on disposal.

Measure before migrating the whole framework; see
[docs/BENCHMARKING.md](BENCHMARKING.md).

## Migration rule of thumb

Keep `cx.notify()` / `cx.emit()` for *discrete domain events* ("document
saved", "selection changed", "window opened"). Use signals for *derived and
frequently changing UI state* (values displayed, enabled/disabled, computed
summaries). The two coexist cleanly: an event handler can write a signal,
and a signal effect can emit an event.
