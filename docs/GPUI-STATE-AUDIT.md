# GPUI state management: code audit

References are to `zed-industries/gpui` commit
`17109f07a5a7f75b484de73404341b40497c957a` (0.3.0).

## 1. The storage layer: `Entity<T>`

`crates/gpui/src/app/entity_map.rs:57` defines `EntityMap`:

- `entities: SecondaryMap<EntityId, Box<dyn Any>>` — the actual state values.
- `accessed_entities: RefCell<AccessedEntities>` — records which entities a
  frame read (`frame` plus nested `scopes`, pushed/popped by
  `push_access_scope` / `pop_access_scope`).
- `ref_counts: Arc<RwLock<EntityRefCounts>>` — `SlotMap<EntityId, AtomicUsize>`
  so `Entity<T>` / `WeakEntity<T>` handle clones are ref-counted and slot
  reuse is deferred until `take_dropped()`.

`cx.new(|cx| ...)` reserves a slot and inserts the value; `Entity<T>::read`
borrows `&T`, `Entity<T>::update` leases the `Box<dyn Any>` off the map onto
the stack so `&mut T` and `&mut Context<T>` can be handed to a closure
without aliasing. `Context<T>` (`crates/gpui/src/app/context.rs:18`) is
`&mut App` plus a `WeakEntity<T>`.

**Important:** `Entity` is not just "state". It is the identity and lifetime
substrate for views (`impl Render`), window roots, focus handles, globals,
actions, subscriptions and async tasks. Deleting it would mean rewriting
most of GPUI.

## 2. The notification layer: `notify` / `emit`

`Context<T>::notify` (`app/context.rs:223`) delegates to `App::notify`
(`app.rs:3304`). `Context<T>::emit` goes through `App::emit`, and returns
`Effect::Emit` (`app.rs:3564`).

`App::notify(entity_id)` does **not** call observers inline:

1. Looks up `window_invalidators_by_entity[entity_id]` and filters to windows
   that currently track the entity (`tracked_entities`).
2. For each live window invalidator, calls `WindowInvalidator::invalidate_view`
   (`window.rs:209`), which inserts the entity into `dirty_views`, sets
   `dirty = true`, wakes the platform window, and pushes `Effect::Notify`.
3. If there are no live invalidators, it queues `Effect::Notify` via
   `pending_notifications` (deduped) so `cx.observe` handlers will run.

`App::flush_effects` (`app.rs:2394`) drains `pending_effects` in a loop:
`Effect::Notify` → `apply_notify_effect` (`app.rs:2497`) runs the
`observers` `SubscriberSet` for that `EntityId`; `Effect::Emit` runs the
`event_listeners` keyed by `(EntityId, TypeId)`; `Effect::Defer`,
`Effect::EntityCreated`, `Effect::NotifyGlobalObservers`, `Effect::RefreshWindows`
handle the rest. Effects can enqueue more effects until the queue empties.

Subscriptions:
- `Context<T>::observe` (`app/context.rs:61`) / `App::observe` (`app.rs:1496`)
  — "something called `notify` on this entity"; no payload.
- `Context<T>::subscribe` (`app/context.rs:93`) / `App::subscribe`
  (`app.rs:1572`) — typed event from `EventEmitter<E>`.
- `Context<T>::observe_global` / `App::observe_global` — global notifies.
- `Subscription` (`subscription.rs`) is a ref-counted handle; `.detach()`
  keeps the callback alive for as long as both entities do.

## 3. The draw layer: accessed entities and `dirty_views`

GPUI 0.3.x already has a real *coarse* fine-grained invalidation improvement:

- During `draw_inner` (`window.rs:3877`), `cx.clear_accessed_entities()`
  resets the recorder; every `Entity::read`/`update` inside `render` (and
  element layout/paint) records its `EntityId` in `AccessedEntities`.
  `detect_accessed_entities` (`app.rs:1510`) scopes this per element via
  `push_access_scope` / `pop_access_scope`.
- At the end of the draw, `App::record_frame_entity_accesses` (`app.rs:1533`)
  builds `window_invalidators_by_entity` and `tracked_entities` for that
  window: "if entity X notifies, invalidate this window".
- `WindowInvalidator::invalidate_view` marks `dirty_views`;
  `Window::invalidate_entities` (`window.rs:4090`) expands those entity ids
  through `dispatch_tree.view_path_reversed(view_id)` via `mark_view_dirty`
  (`window.rs:2556`), i.e. marks the view and its ancestors dirty.
- `Window::use_state` / `use_keyed_state` (`window.rs:4898`, `4924`) create
  element-local `Entity<S>` handles keyed by call site or `ElementId` so
  small UI state doesn't need a field on the parent view.

**Cost model:** granularity stops at the *view/entity* and at the *draw*.
There is no record of which field or property inside a view was read. When
any entity the view read calls `notify`, `Render::render` runs again and
returns a brand-new element tree (`element.rs:173`): new `Div` builders,
new styles, new children, new closures, new strings. GPUI then reconciles
that tree against `rendered_frame.records`, re-runs layout on affected
nodes, and repaints. The work grows with the size of the view, not with
the size of the state change. That is the exact cost nsh's signals remove.

## 4. What GPUI does *not* have

- No read-tracking per signal / field. `cx.notify()` is untyped and manual;
  forgetting it silently freezes the UI; calling it too often re-renders
  everything that read the entity.
- No derived/cached state (`computed`) that only recomputes when its inputs
  change.
- No automatic effect lifetime/owner tied to a component or view scope
  (subscriptions are manual `Subscription` handles).
- No batched writes at the reactive level (though `App::update` batches
  `Effect` delivery until the outermost update finishes).
- No way to update a single element property without re-running `render`.

## 5. What must be kept when adding signals

| GPUI piece | Keep or replace? | Why |
| --- | --- | --- |
| `EntityMap` / `Entity<T>` / `WeakEntity<T>` | **Keep** | Storage, identity, lifetimes, leak detection, `App` context. |
| `App::notify`, `observers`, `event_listeners` | **Keep for imperative APIs**, bypass for signal bindings | `cx.observe` / `cx.subscribe` are used throughout the ecosystem; signal writes should not fire entity observers unless explicitly bound. |
| `WindowInvalidator` / `dirty_views` / `AccessedEntities` | **Keep and extend** | This is already the invalidation sink; signals can feed it directly. |
| `Render::render` rebuilding the element tree | **Replace incrementally** | Move static subtrees and reactive properties to bindings; eventually emit patches directly like nsh's `Op`s. |
| `Subscription` / `Global` / `Context<T>` | **Keep** | Signal owners can be tied to them (`Owner::dispose_with`). |
