# Benchmarking the signal path

Do not judge signals by a hello-world counter. The win appears when a large
view has small, frequent changes, or when derived values change rarely.

## Workloads (mirroring nsh's `docs/dev/performance.md` rationale)

1. **One value changing often in a large component.** A view with ~200
   child elements and one ticking clock/text value; update the value
   hundreds of times and measure total `App::update` + `render` + layout
   time. With signals, cost should be roughly constant in the number of
   *unchanged* elements; with `cx.notify()`, it scales with view size.
2. **Derived value that rarely changes.** `signal(n)` → `computed(n % 2)` →
   binding. Write `n` many times; only the writes that flip parity should
   dirty the view.
3. **Batched updates.** Write 20 signals in one `update` / `batch` call;
   verify one invalidation and one effect run.
4. **Diamond dependencies.** Two memos derived from one source feeding a
   third; verify the join runs once per source change.
5. **Mount cost.** Mount 200 buttons/views; expect a higher first-frame
   cost for bindings (nsh measured ~1.04 ms vs 0.75 ms core time, +40%),
   then much cheaper updates.
6. **Leak / disposal.** Mount and unmount many views with signal bindings;
   assert `slots_in_use()` returns to baseline and no effects run after
   disposal.

## How to measure inside GPUI

- Use `gpui`'s `bench-support` feature / `bench_metrics` (see
  `crates/gpui/src/bench.rs`), or `TestAppContext` with a fake clock for
  deterministic frame counts (`crates/gpui/src/app/test_context.rs`).
- Record `WindowInvalidator`'s `update_count` (available under the
  `profiler` feature, `window.rs:169`) to count invalidations per second.
- Record how many `Render::render` calls happen per 1,000 signal writes:
  this is the headline metric of the migration (target: proportional to
  *changed bindings*, not to *writes × views*).
- Use `cargo bench` on `gpui-signal` for pure graph throughput; the graph
  test module already includes timing harnesses for the scheduler.

## Sanity checks

```sh
cargo test -p gpui-signal           # graph + public API semantics
cargo test -p gpui --features test-support
cargo bench -p gpui --features bench-support
```

Assertions that should hold for any signal binding:

- Writing an equal `PartialEq` value runs zero effects.
- Writing inside `batch` runs each dependent effect once.
- Disposing the owner removes all its effects and cleanups, and subsequent
  `try_set` / `try_get` return `false` / `None`.
- A signal read inside an effect is tracked; a read inside `untracked` is
  not.
