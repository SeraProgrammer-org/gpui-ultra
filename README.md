# gpui-ultra

Fine-grained reactive **signals** for a modified build of
[zed-industries/gpui](https://github.com/zed-industries/gpui), using the same
reactive graph algorithm as [longbridge/nsh](https://github.com/longbridge/nsh)
without using nsh itself.

## Short answers

**How does GPUI do state management today?**
Everything lives in `Entity<T>` (an arena of `Box<dyn Any>` with ref-counted
handles). You mutate an entity in `entity.update(cx, ...)`, call `cx.notify()`
to say "I changed", and optionally `cx.emit(event)` for typed events. Other
entities listen with `cx.observe` / `cx.subscribe`. GPUI tracks which entities
were *read during a draw* (`AccessedEntities`) and uses `WindowInvalidator` to
mark the views whose `Render::render` must run again. There is no per-field
dependency tracking: when an entity notifies, its `render` builds a fresh
element tree which GPUI reconciles against the previous frame. See
[docs/GPUI-STATE-AUDIT.md](docs/GPUI-STATE-AUDIT.md).

**What does nsh do?**
NSH's TSX and Rust components both run on one generic Solid 1.9 reactive graph
(`nsh_core::reactive::Graph<H>`): `signal`, `computed`, `effect`, `owner`,
`batch`. A component runs **once**; writes run only the computations that read
the changed signal, and each binding emits a small `Patch`/`Op` instead of
rebuilding and diffing the whole element tree. See
[docs/NSH-SIGNALS.md](docs/NSH-SIGNALS.md).

**Can we remove GPUI's state system and replace it with signals?**
Not wholesale. `Entity<T>` is also GPUI's lifetime/ownership substrate for
views, window handles, focus, globals, actions and async tasks. What you
*remove* is the **notify → whole-view re-render → element-tree diff** path for
reactive UI state, and replace it with signal-driven bindings. Keep `Entity`
as the owner of a view's signal root and as the handle to GPUI services. See
[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## What changes, and what does not

**No TSX, no JavaScript, no QuickJS, no nsh runtime.** We take only the
reactive graph algorithm (Solid 1.9's scheduler, written in plain Rust) and
its Rust-host signal API. Your app is still a normal Rust GPUI app.

| Stays GPUI (unchanged) | Changes |
| --- | --- |
| `application().run`, `cx.open_window`, `Window`, `App`, `Context<T>` | State fields + manual `cx.notify()` → `signal<T>` / `computed<T>` |
| `div()`, `Styled`, flexbox/Taffy layout, `Element`, `Scene`, GPU renderers | `cx.observe` chains for derived UI state → `render_effect` / bindings |
| `Entity<T>`, `WeakEntity<T>`, `Global`, `Subscription`, `EventEmitter` | `cx.notify()` → `WindowInvalidator` / reactive element patches on signal writes |
| Actions, keymaps, focus, input, accessibility, platform backends | `Entity` stays as the *owner* of a view's signal root (via `Owner`) |

Before (GPUI):

```rust
struct Counter { count: i32 }
// in an event: self.count += 1; cx.notify();
// in render:   div().child(format!("{}", self.count))
```

After (signals, same GPUI element API):

```rust
struct Counter { count: Signal<i32> }
// in an event: self.count.update(|n| *n += 1);
// in render:   div().child(format!("{}", self.count.get_untracked()))
```

Imperative events (`cx.emit` / `cx.subscribe`, `cx.observe`) can stay as they
are; signals replace the *derived, frequently changing UI state* path. So the
answer is: **GPUI stays, only the state/change-propagation layer changes** —
and if you want the full performance win, element properties become reactive
so a signal write patches just that property instead of re-running
`Render::render` for the whole view.

## What is in this repo

| Crate | What it does |
| --- | --- |
| `crates/gpui-signal` | Pure-std, zero-dependency Solid-style reactive graph (vendored from nsh, Apache-2.0) with a Rust host: `Signal<T>`, `Memo<T>`, `effect`, `render_effect`, `Owner`, `batch`, `untracked`, `cleanup`, context. Includes ~2,300 lines of upstream scheduling tests plus public-API tests. |
| `crates/gpui-ultra` | Companion bridge to unmodified GPUI 0.3.x: stores a signal `Runtime` in an `App` global, binds signal reads to `Entity` invalidation, flushes effects through `App::notify`. Includes `examples/counter.rs`. |

```rust
use gpui_signal::{Runtime, batch, computed, effect, signal};

let rt = Runtime::new();
let _entered = rt.enter();

let count = signal(0);
let doubled = computed(move || count.get() * 2);
effect(move || println!("doubled = {}", doubled.get()));

batch(|| {
    count.set(1);
    count.set(2); // only one effect run, doubled = 4
});
```

With the GPUI bridge:

```rust
use gpui::{App, Entity};
use gpui_signal::signal;
use gpui_ultra::{EntitySignalExt, SignalAppExt, install};

fn setup(cx: &mut App, view: &Entity<MyView>) {
    install(cx);
    cx.update_with_signals(|cx| {
        let _entered = gpui_ultra::enter(cx);
        let count = signal(0);
        let doubled = gpui_signal::computed(move || count.get() * 2);
        view.bind_signals(cx, move || {
            let _ = doubled.get(); // notify only when doubled changes
        });
    });
}
```

## Verification

There is no Rust toolchain in the sandbox this repo was authored in, so nothing
has been compiled here yet. To verify on a machine with Rust (1.88+ / edition
2024) and network access to GitHub:

```sh
cargo test -p gpui-signal
cargo check -p gpui-ultra
```

`cargo test -p gpui-signal` runs the inherited nsh graph suite plus
`crates/gpui-signal/tests/api.rs`. `gpui-ultra` pulls `gpui` from GitHub and
needs GPUI's usual platform libraries to link.

## Next steps

- [docs/GPUI-STATE-AUDIT.md](docs/GPUI-STATE-AUDIT.md) — exact GPUI code map.
- [docs/NSH-SIGNALS.md](docs/NSH-SIGNALS.md) — how nsh's signal graph works.
- [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) — what to keep, what to remove, tradeoffs.
- [docs/MIGRATION.md](docs/MIGRATION.md) — concrete patch steps for your GPUI fork.
- [docs/BENCHMARKING.md](docs/BENCHMARKING.md) — how to measure the gain.

## License & attribution

Apache-2.0. `crates/gpui-signal/src/reactive.rs` and
`crates/gpui-signal/src/reactive/tests.rs` are adapted from
`longbridge/nsh` commit `dbc33b50f59d4bad964216b72a26dbc540215f88`
(Apache-2.0, Copyright 2026 Longbridge). GPUI references are against
`zed-industries/gpui` commit `17109f07a5a7f75b484de73404341b40497c957a`.
See [NOTICE](NOTICE).
