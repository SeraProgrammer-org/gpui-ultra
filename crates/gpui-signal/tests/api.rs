//! Public API tests on top of the vendored reactive graph.
//! The graph itself carries its own 2,300-line scheduling test suite in
//! `src/reactive/tests.rs`.

use std::{cell::Cell, rc::Rc};

use gpui_signal::{
    Owner, Runtime, SignalEquals, batch, cleanup, computed, computed_with, create_root, effect,
    provide_context, render_effect, signal, signal_with, stored, untracked, use_context,
};

fn with_runtime<R>(f: impl FnOnce() -> R) -> R {
    let rt = Runtime::new();
    let _entered = rt.enter();
    let result = f();
    gpui_signal::flush();
    let failures = rt.take_failures();
    assert!(failures.is_empty(), "computation panics: {failures:?}");
    assert!(!rt.take_runaway(), "effect ran away");
    result
}

#[test]
fn signal_skips_equal_writes() {
    with_runtime(|| {
        let count = signal(1);
        let runs = Rc::new(Cell::new(0));
        let runs_clone = runs.clone();
        effect(move || {
            let _ = count.get();
            runs_clone.set(runs_clone.get() + 1);
        });
        assert_eq!(runs.get(), 1);
        count.set(1);
        assert_eq!(runs.get(), 1);
        count.set(2);
        assert_eq!(runs.get(), 2);
        assert_eq!(count.get(), 2);
    });
}

#[test]
fn signal_with_never_notifies_on_every_write() {
    with_runtime(|| {
        let tick = signal_with(0u32, SignalEquals::Never);
        let runs = Rc::new(Cell::new(0));
        let r = runs.clone();
        effect(move || {
            let _ = tick.get();
            r.set(r.get() + 1);
        });
        tick.set(0);
        assert_eq!(runs.get(), 2);
    });
}

#[test]
fn memo_deduplicates_diamond_dependencies() {
    with_runtime(|| {
        let source = signal(1);
        let left = computed(move || source.get() * 2);
        let right = computed(move || source.get() * 3);
        let sum_runs = Rc::new(Cell::new(0));
        let sum = {
            let runs = sum_runs.clone();
            computed(move || {
                runs.set(runs.get() + 1);
                left.get() + right.get()
            })
        };
        let seen = Rc::new(Cell::new(0));
        let obs = seen.clone();
        effect(move || obs.set(sum.get()));
        assert_eq!(seen.get(), 5);
        assert_eq!(sum_runs.get(), 1);
        source.set(2);
        assert_eq!(seen.get(), 10);
        assert_eq!(sum_runs.get(), 2);
    });
}

#[test]
fn memo_does_not_notify_when_result_is_unchanged() {
    with_runtime(|| {
        let n = signal(1);
        let even = computed(move || n.get() % 2 == 0);
        let runs = Rc::new(Cell::new(0));
        let r = runs.clone();
        effect(move || {
            let _ = even.get();
            r.set(r.get() + 1);
        });
        n.set(3);
        assert_eq!(runs.get(), 1);
        n.set(4);
        assert_eq!(runs.get(), 2);
    });
}

#[test]
fn batch_coalesces_writes() {
    with_runtime(|| {
        let a = signal(0);
        let b = signal(0);
        let runs = Rc::new(Cell::new(0));
        let r = runs.clone();
        effect(move || {
            r.set(r.get() + 1);
            let _ = a.get() + b.get();
        });
        batch(|| {
            a.set(1);
            b.set(2);
            a.set(3);
        });
        assert_eq!(runs.get(), 2);
        assert_eq!(a.get() + b.get(), 5);
    });
}

#[test]
fn render_effect_runs_before_user_effect() {
    with_runtime(|| {
        let n = signal(0);
        let order = Rc::new(std::cell::RefCell::new(Vec::new()));
        let first = order.clone();
        render_effect(move || {
            let _ = n.get();
            first.borrow_mut().push("render");
        });
        let second = order.clone();
        effect(move || {
            let _ = n.get();
            second.borrow_mut().push("user");
        });
        order.borrow_mut().clear();
        n.set(1);
        assert_eq!(&*order.borrow(), &["render", "user"]);
    });
}

#[test]
fn untracked_read_does_not_subscribe() {
    with_runtime(|| {
        let n = signal(0);
        let runs = Rc::new(Cell::new(0));
        let r = runs.clone();
        effect(move || {
            let _ = untracked(|| n.get());
            r.set(r.get() + 1);
        });
        n.set(1);
        assert_eq!(runs.get(), 1);
        assert_eq!(n.get(), 1);
    });
}

#[test]
fn owner_disposal_runs_cleanups_and_stops_effects() {
    with_runtime(|| {
        let n = signal(0);
        let effect_runs = Rc::new(Cell::new(0));
        let cleaned = Rc::new(Cell::new(0));
        let er = effect_runs.clone();
        let cr = cleaned.clone();
        let (owner, _) = create_root(move || {
            effect(move || {
                let _ = n.get();
                er.set(er.get() + 1);
            });
            cleanup(move || cr.set(cr.get() + 1));
        });
        assert_eq!(effect_runs.get(), 1);
        n.set(1);
        assert_eq!(effect_runs.get(), 2);
        owner.dispose();
        assert_eq!(cleaned.get(), 1);
        n.set(2);
        assert_eq!(effect_runs.get(), 2);
    });
}

#[test]
fn linked_owners_dispose_children_first() {
    with_runtime(|| {
        let order = Rc::new(std::cell::RefCell::new(Vec::new()));
        let outer_log = order.clone();
        let (owner, child) = create_root(move || {
            cleanup(move || outer_log.borrow_mut().push("outer"));
            let inner = order.clone();
            create_root(move || {
                cleanup(move || inner.borrow_mut().push("inner"));
            })
            .0
        });
        child.dispose_with(owner);
        owner.dispose();
        assert_eq!(&*order.borrow(), &["inner", "outer"]);
    });
}

#[test]
fn context_is_inherited_and_shadowed() {
    with_runtime(|| {
        let (owner, outer) = create_root(|| {
            provide_context("outer");
            let (inner_owner, inner) = create_root(|| {
                provide_context("inner");
                use_context::<&'static str>()
            });
            assert_eq!(inner, Some("inner"));
            inner_owner.dispose();
            use_context::<&'static str>()
        });
        assert_eq!(outer, Some("outer"));
        owner.dispose();
    });
}

#[test]
fn stored_is_owner_scoped_and_non_reactive() {
    with_runtime(|| {
        let value = stored(10);
        let runs = Rc::new(Cell::new(0));
        let r = runs.clone();
        let (owner, _) = create_root(move || {
            effect(move || {
                let _ = value.get();
                r.set(r.get() + 1);
            });
        });
        value.with(|v| *v = 20);
        assert_eq!(runs.get(), 1);
        assert_eq!(value.get(), 20);
        owner.dispose();
        assert_eq!(value.try_get(), None);
    });
}

#[test]
fn update_and_read_only_view() {
    with_runtime(|| {
        let count = signal(String::from("a"));
        let read = count.read_only();
        let seen = Rc::new(std::cell::RefCell::new(String::new()));
        let s = seen.clone();
        effect(move || *s.borrow_mut() = read.get());
        count.update(|s| s.push('b'));
        assert_eq!(&*seen.borrow(), "ab");
    });
}

#[test]
fn computed_with_never_allows_non_partial_eq() {
    struct NoEq(u32);
    with_runtime(|| {
        let n = signal(1u32);
        let memo = computed_with(move || NoEq(n.get()));
        assert_eq!(memo.with(|v| v.0), 1);
        n.set(2);
        assert_eq!(memo.with(|v| v.0), 2);
    });
}

#[test]
fn owner_run_batches_and_keeps_owner() {
    with_runtime(|| {
        let n = signal(0);
        let runs = Rc::new(Cell::new(0));
        let r = runs.clone();
        let owner: Owner;
        (owner, _) = create_root(move || {
            effect(move || {
                let _ = n.get();
                r.set(r.get() + 1);
            });
            Owner::current()
        });
        owner.run(|| {
            n.set(1);
            n.set(2);
        });
        assert_eq!(runs.get(), 2);
        owner.dispose();
    });
}
