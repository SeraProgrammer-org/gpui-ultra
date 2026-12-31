//! The Rust host for the reactive graph: `Rc<dyn Any>` values, boxed
//! computations, function-pointer equality comparisons.
//!
//! Adapted from `longbridge/nsh`, `crates/nsh-core/src/element/reactive.rs`
//! (commit dbc33b50f59d4bad964216b72a26dbc540215f88, Apache-2.0), with all
//! NSH-specific ambient state, hosts, APIs and error boundaries removed.

use std::{
    any::{Any, TypeId},
    cell::{Cell, UnsafeCell},
    panic::AssertUnwindSafe,
    rc::Rc,
};

use crate::reactive::{self as r, Graph};

/// A value in the graph (`None`: none yet, an effect's).
pub(crate) type Value = Option<Rc<dyn Any>>;
/// A computation of the graph. One method rather than `dyn Fn`, whose
/// vtables, one per closure, also hold `FnMut` / `FnOnce` shims.
pub(crate) trait Compute {
    fn run(&self, prev: Value) -> Value;
}

impl<F: Fn(Value) -> Value> Compute for F {
    fn run(&self, prev: Value) -> Value {
        self(prev)
    }
}

pub(crate) type Func = Rc<dyn Compute>;
pub(crate) type Compare = fn(&dyn Any, &dyn Any) -> bool;

/// State kept in the graph by [`RustHost`].
#[derive(Default)]
pub(crate) struct RuntimeData {
    /// Panics of computations, with the owner they ran under, for the host
    /// to report and handle.
    pub(crate) failures: Vec<(u32, String)>,
    /// Whether an effect ran away (kept changing what it read).
    pub(crate) runaway: bool,
}

/// The graph's host for Rust values and closures.
#[derive(Clone, Copy)]
pub(crate) struct RustHost;

thread_local! {
    static CURRENT: Cell<*mut Graph<RustHost>> = const { Cell::new(std::ptr::null_mut()) };
}

/// The reactive graph entered on this thread ([`Runtime::enter`]).
#[must_use = "the runtime is entered while the guard lives"]
pub struct Entered {
    previous: *mut Graph<RustHost>,
}

impl Drop for Entered {
    fn drop(&mut self) {
        CURRENT.with(|c| c.set(self.previous));
    }
}

/// Owns a reactive graph. GPUI runs on one thread, so an app owns one
/// `Runtime` (usually stored on `App` or as a GPUI `Global`) and enters it
/// around updates and draws.
pub struct Runtime {
    graph: Box<UnsafeCell<Graph<RustHost>>>,
}

impl Default for Runtime {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for Runtime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SignalRuntime")
    }
}

impl Runtime {
    pub fn new() -> Self {
        Self {
            graph: Box::new(UnsafeCell::new(Graph::new(RuntimeData::default()))),
        }
    }

    /// Makes this runtime the thread's until the guard drops (entries nest).
    pub fn enter(&self) -> Entered {
        let previous = CURRENT.with(|c| c.replace(self.graph.get()));
        Entered { previous }
    }

    /// The panics of computations since the last call, with the owner each
    /// ran under.
    pub fn take_failures(&self) -> Vec<(crate::owner::Owner, String)> {
        let _entered = self.enter();
        let graph = graph();
        std::mem::take(&mut graph.data.failures)
            .into_iter()
            .map(|(id, message)| (crate::owner::Owner::of(graph, id), message))
            .collect()
    }

    /// Whether an effect ran away since the last call, resetting the flag.
    pub fn take_runaway(&self) -> bool {
        let _entered = self.enter();
        std::mem::take(&mut graph().data.runaway)
    }

    /// Frees what the graph holds at teardown, without running component
    /// code.
    pub fn free_all(&self) {
        let _entered = self.enter();
        graph().free_all(RustHost);
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        // Cleanups and values may hold handles: release them inside the
        // runtime, before it goes.
        self.free_all();
    }
}

/// The entered graph, or `None` when no runtime is entered.
pub(crate) fn try_graph() -> Option<&'static mut Graph<RustHost>> {
    let ptr = CURRENT.with(Cell::get);
    (!ptr.is_null()).then(|| {
        // SAFETY: an entered runtime lives until its `Entered` guard drops.
        unsafe { &mut *ptr }
    })
}

/// The entered graph. Panics when no runtime is entered.
#[inline]
pub(crate) fn graph() -> &'static mut Graph<RustHost> {
    try_graph().expect(
        "no signal runtime: enter a `gpui_signal::Runtime` before using signals",
    )
}

/// Unwinds a computation that was disposed while it ran: its result is
/// no one's, so it stops quietly rather than as a failure.
pub(crate) struct DisposedRun;

/// Extracts a readable message from a caught panic payload.
pub(crate) fn panic_message(panic: Box<dyn Any + Send>) -> String {
    if let Some(s) = panic.downcast_ref::<&str>() {
        (*s).to_owned()
    } else if let Some(s) = panic.downcast_ref::<String>() {
        s.clone()
    } else {
        "non-string panic".to_owned()
    }
}

// SAFETY: the graph is the one entered on this thread; the graph's functions
// and the handles here take only short borrows of it.
unsafe impl r::Host for RustHost {
    type Value = Value;
    type Func = Func;
    type Equals = Compare;
    type Cleanup = Box<dyn FnOnce()>;
    type Context = (TypeId, Rc<dyn Any>);
    type Data = RuntimeData;

    #[inline]
    unsafe fn graph<'a>(self) -> &'a mut Graph<Self> {
        graph()
    }

    #[inline]
    fn empty() -> Value {
        None
    }

    #[inline]
    fn dup(self, v: &Value) -> Value {
        v.clone()
    }

    #[inline]
    fn free(self, v: Value) {
        drop(v);
    }

    #[inline]
    fn dup_func(self, f: &Func) -> Func {
        f.clone()
    }

    #[inline]
    fn free_func(self, f: Func) {
        drop(f);
    }

    fn dup_equals(self, e: &Compare) -> Compare {
        *e
    }

    fn free_equals(self, _: Compare) {}

    fn call(self, f: &Func, prev: Value) -> Option<Value> {
        match std::panic::catch_unwind(AssertUnwindSafe(|| f.run(prev))) {
            Ok(value) => Some(value),
            Err(panic) if panic.is::<DisposedRun>() => None,
            Err(panic) => {
                let message = panic_message(panic);
                let graph = graph();
                let owner = graph.owner();
                graph.data.failures.push((owner, message));
                None
            }
        }
    }

    #[inline]
    fn same(self, a: &Value, b: &Value) -> bool {
        match (a, b) {
            (Some(a), Some(b)) => Rc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        }
    }

    fn truthy(self, v: &Value) -> bool {
        v.as_ref()
            .and_then(|v| v.downcast_ref::<bool>())
            .copied()
            .unwrap_or(v.is_some())
    }

    fn custom_changed(self, e: &Compare, prev: Value, next: &Value) -> bool {
        match (&prev, next) {
            (Some(a), Some(b)) => !e(&**a, &**b),
            (None, None) => false,
            _ => true,
        }
    }

    fn run_cleanup(self, f: Box<dyn FnOnce()>) {
        if let Err(panic) = std::panic::catch_unwind(AssertUnwindSafe(f)) {
            let message = panic_message(panic);
            let graph = graph();
            let owner = graph.owner();
            graph.data.failures.push((owner, message));
        }
    }

    fn free_cleanup(self, f: Box<dyn FnOnce()>) {
        drop(f);
    }

    fn runaway(self) {
        graph().data.runaway = true;
    }
}
