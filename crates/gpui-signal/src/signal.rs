//! Signals, memos, effects, context and reactive lifetimes.
//!
//! Adapted from `longbridge/nsh`, `crates/nsh-core/src/element/reactive.rs`
//! (commit dbc33b50f59d4bad964216b72a26dbc540215f88, Apache-2.0), with all
//! NSH-specific ambient state, view bindings, APIs and error boundaries
//! removed.

use std::{
    any::{Any, TypeId},
    cell::RefCell,
    fmt,
    marker::PhantomData,
    mem::ManuallyDrop,
    rc::Rc,
};

use crate::{
    host::{Compare, Compute, DisposedRun, Func, RustHost, Value, graph},
    owner::{Handle, Owner},
    reactive::{self as r, Equals, Kind},
};

/// How a signal decides that a write changed it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignalEquals {
    /// Every write notifies (types without `PartialEq`, or values that
    /// change in place).
    Never,
}

/// A value that is read in bindings and written from anywhere: reading it
/// in a computation subscribes the computation.
pub struct Signal<T> {
    handle: Handle,
    _t: PhantomData<fn() -> T>,
}

impl<T> Clone for Signal<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for Signal<T> {}

impl<T> PartialEq for Signal<T> {
    fn eq(&self, other: &Self) -> bool {
        self.handle == other.handle
    }
}

impl<T> fmt::Debug for Signal<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Signal({})", self.handle.id)
    }
}

/// A new signal holding `value`, owned by the current owner. A write of an
/// equal value notifies no one.
pub fn signal<T: PartialEq + 'static>(value: T) -> Signal<T> {
    make_signal(value, Equals::Custom(compare::<T>))
}

/// A new signal holding `value` whose every write notifies.
pub fn signal_with<T: 'static>(value: T, equals: SignalEquals) -> Signal<T> {
    match equals {
        SignalEquals::Never => make_signal(value, Equals::Never),
    }
}

fn make_signal<T: 'static>(value: T, equals: Equals<Compare>) -> Signal<T> {
    Signal {
        handle: owned_signal(Some(Rc::new(value)), equals),
        _t: PhantomData,
    }
}

/// A signal node of the current owner; under [`r::DISPOSED`] one disposed
/// at once, its handle naming nothing.
#[inline(never)]
fn owned_signal(value: Value, equals: Equals<Compare>) -> Handle {
    let id = graph().owned_signal(value, equals);
    let handle = {
        let g = graph();
        Handle::of(g, id)
    };
    if graph().owner() == r::DISPOSED {
        #[cfg(any(panic = "abort", test))]
        if r::goes_with_run(RustHost, id) {
            return handle;
        }
        r::dispose(RustHost, id);
    }
    handle
}

/// A value of the current owner that is not reactive: a `Copy` handle to
/// state closures share but nothing displays (a running task, a cache). It
/// goes with the owner.
pub struct Stored<T: 'static>(Signal<Rc<RefCell<T>>>);

impl<T> Clone for Stored<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for Stored<T> {}

impl<T: 'static> Stored<T> {
    /// `f` of the value, which it may change.
    pub fn with<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        self.0.with_untracked(|cell| f(&mut cell.borrow_mut()))
    }

    /// `f` of the value, or `None` once the value's owner was disposed.
    pub fn try_with<R>(&self, f: impl FnOnce(&mut T) -> R) -> Option<R> {
        self.0.is_live().then(|| self.with(f))
    }

    /// Replaces the value, returning the old one.
    pub fn replace(&self, value: T) -> T {
        self.with(|v| std::mem::replace(v, value))
    }
}

impl<T: Clone + 'static> Stored<T> {
    /// A copy of the value (reading it subscribes nothing).
    pub fn get(&self) -> T {
        self.with(|v| v.clone())
    }
}

/// A value of the current owner that is not reactive.
pub fn stored<T: 'static>(value: T) -> Stored<T> {
    Stored(signal_with(Rc::new(RefCell::new(value)), SignalEquals::Never))
}

/// A read-only view of a [`Signal`].
pub struct ReadSignal<T> {
    handle: Handle,
    _t: PhantomData<fn() -> T>,
}

impl<T> Clone for ReadSignal<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for ReadSignal<T> {}

impl<T> PartialEq for ReadSignal<T> {
    fn eq(&self, other: &Self) -> bool {
        self.handle == other.handle
    }
}

impl<T> fmt::Debug for ReadSignal<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ReadSignal({})", self.handle.id)
    }
}

/// A value computed from others and cached: it runs again only when what it
/// read changed, and notifies only when its result changed.
pub struct Memo<T> {
    handle: Handle,
    _t: PhantomData<fn() -> T>,
}

impl<T> Clone for Memo<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for Memo<T> {}

impl<T> PartialEq for Memo<T> {
    fn eq(&self, other: &Self) -> bool {
        self.handle == other.handle
    }
}

impl<T> fmt::Debug for Memo<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Memo({})", self.handle.id)
    }
}

/// A memo of `f`, owned by the current owner.
pub fn computed<T: PartialEq + 'static>(f: impl Fn() -> T + 'static) -> Memo<T> {
    let func: Func = Rc::new(move |_| Some(Rc::new(f()) as Rc<dyn Any>));
    Memo {
        handle: make_memo(func, compare::<T>),
        _t: PhantomData,
    }
}

/// A memo of `f` that notifies on every recomputation (`T` need not be
/// `PartialEq`).
pub fn computed_with<T: 'static>(f: impl Fn() -> T + 'static) -> Memo<T> {
    let func: Func = Rc::new(move |_| Some(Rc::new(f()) as Rc<dyn Any>));
    Memo {
        handle: make_memo(func, Equals::Never),
        _t: PhantomData,
    }
}

#[inline(never)]
fn make_memo(func: Func, equals: Equals<Compare>) -> Handle {
    let id = r::memo(RustHost, func, None, equals, false);
    let g = graph();
    Handle::of(g, id)
}

macro_rules! readable {
    ($name:ident, $what:literal) => {
        impl<T: 'static> $name<T> {
            /// The value (a clone), subscribing the running computation.
            #[track_caller]
            pub fn get(&self) -> T
            where
                T: Clone,
            {
                self.with(T::clone)
            }

            /// `f` of the value, subscribing the running computation.
            #[track_caller]
            pub fn with<R>(&self, f: impl FnOnce(&T) -> R) -> R {
                read_value(self.handle, $what, true, f)
            }

            /// The value (a clone), without subscribing.
            #[track_caller]
            pub fn get_untracked(&self) -> T
            where
                T: Clone,
            {
                self.with_untracked(T::clone)
            }

            /// `f` of the value, without subscribing.
            #[track_caller]
            pub fn with_untracked<R>(&self, f: impl FnOnce(&T) -> R) -> R {
                read_value(self.handle, $what, false, f)
            }

            /// Whether its owner lives.
            pub fn is_live(&self) -> bool {
                self.handle.live()
            }

            /// The value, or `None` once its owner was disposed.
            pub fn try_get(&self) -> Option<T>
            where
                T: Clone,
            {
                self.is_live().then(|| self.get())
            }

            /// The graph node id of the handle (for diagnostics).
            pub fn id(&self) -> u32 {
                self.handle.id
            }
        }
    };
}

readable!(Signal, "a signal");
readable!(ReadSignal, "a read-only signal");
readable!(Memo, "a memo");

impl<T: 'static> Signal<T> {
    /// Writes `value`: what read the signal runs again, unless it is equal
    /// to the current value.
    #[track_caller]
    pub fn set(&self, value: T) {
        self.handle.expect("a signal");
        #[cfg(debug_assertions)]
        r::warn_write(RustHost, self.handle.id, Some(std::panic::Location::caller()));
        write_signal(self.handle, value);
    }

    /// Writes `value`; false (and nothing written) once the signal's owner
    /// was disposed.
    #[track_caller]
    pub fn try_set(&self, value: T) -> bool {
        if !self.handle.live() {
            return false;
        }
        #[cfg(debug_assertions)]
        r::warn_write(RustHost, self.handle.id, Some(std::panic::Location::caller()));
        write_signal(self.handle, value)
    }

    /// Changes the value in place and writes it. The value is cloned only
    /// while something else holds it (a reader in the middle of `with`).
    #[track_caller]
    pub fn update(&self, f: impl FnOnce(&mut T))
    where
        T: Clone,
    {
        #[cfg(debug_assertions)]
        r::warn_write(RustHost, self.handle.id, Some(std::panic::Location::caller()));
        let taken = {
            let id = self.handle.expect("a signal");
            graph().replace_value(id, None)
        };
        let shared = taken
            .and_then(|v| v.downcast::<T>().ok())
            .expect("a signal holds its type");
        let mut guard = UpdateGuard {
            handle: self.handle,
            value: Some(shared),
        };
        if let Some(value) = &mut guard.value {
            f(Rc::make_mut(value));
        }
    }

    /// A read-only view of the signal.
    pub fn read_only(&self) -> ReadSignal<T> {
        ReadSignal {
            handle: self.handle,
            _t: PhantomData,
        }
    }
}

/// Writes back the value [`Signal::update`] took out of its signal when the
/// update returns, and when it unwinds: a panic in the update must not leave
/// the signal empty for every later read.
struct UpdateGuard<T: 'static> {
    handle: Handle,
    value: Option<Rc<T>>,
}

impl<T: 'static> Drop for UpdateGuard<T> {
    fn drop(&mut self) {
        if let Some(value) = self.value.take() {
            finish_signal_update(self.handle, value);
        }
    }
}

fn finish_signal_update(handle: Handle, value: Rc<dyn Any>) {
    if handle.live() {
        r::write(RustHost, handle.id, Some(value));
    }
}

#[cold]
#[inline(never)]
#[track_caller]
pub(crate) fn disposed_handle(running_disposed: bool, what: &str) -> ! {
    if running_disposed && !r::finishes_runs::<RustHost>() {
        std::panic::resume_unwind(Box::new(DisposedRun));
    }
    panic!("{what} read or written after its owner was disposed");
}

enum WriteCheck {
    Gone,
    Unchanged,
    Changed(Option<u32>),
}

/// The non-generic pre-check for [`write_signal`]: runs custom equality,
/// verifies the handle is still live, and snapshots observer state before
/// the new value is stored.
#[inline(never)]
fn check_signal_write(handle: Handle, value: &dyn Any) -> WriteCheck {
    let id = handle.id;
    if let Some(equal) = graph().custom_equals(id).copied() {
        let old = graph().value(id).clone();
        let unchanged = old.as_deref().is_some_and(|old| equal(old, value));
        drop(old);
        if !handle.live() {
            return WriteCheck::Gone;
        }
        if unchanged {
            r::equal_write(RustHost, id);
            return WriteCheck::Unchanged;
        }
    }
    WriteCheck::Changed(graph().observed_generation(id))
}

#[inline(never)]
fn finish_write_any(id: u32, observed: Option<u32>, old: Value) {
    drop(old);
    if let Some(generation) = observed {
        r::notify_after_write(RustHost, id, generation);
    }
}

fn write_signal<T: 'static>(handle: Handle, value: T) -> bool {
    let observed = match check_signal_write(handle, &value) {
        WriteCheck::Gone => return false,
        WriteCheck::Unchanged => return true,
        WriteCheck::Changed(observed) => observed,
    };
    let replaced = {
        let current = graph().value_mut(handle.id);
        if let Some(slot) = current
            .as_mut()
            .and_then(Rc::get_mut)
            .and_then(|v| v.downcast_mut::<T>())
        {
            Err(std::mem::replace(slot, value))
        } else {
            Ok(current.replace(Rc::new(value)))
        }
    };
    let old = match replaced {
        Ok(old) => old,
        Err(old) => {
            drop(old);
            None
        }
    };
    finish_write_any(handle.id, observed, old);
    true
}

#[track_caller]
fn read_value<T: 'static, R>(handle: Handle, what: &str, tracked: bool, f: impl FnOnce(&T) -> R) -> R {
    let value = read_any(handle, what, tracked, TypeId::of::<T>());
    // SAFETY: `read_any` checked that the value is a `T`; `value` keeps it
    // alive while `f` borrows it.
    f(unsafe { &*value.as_ptr().cast::<T>() })
}

/// Node `handle`'s value, checked to be of type `ty`. The non-generic part
/// of every read, out of line: hundreds of types and closures read signals.
#[inline(never)]
#[track_caller]
fn read_any(handle: Handle, what: &str, tracked: bool, ty: TypeId) -> ReadValue {
    let id = {
        let g = graph();
        if !g.live(handle.id, handle.generation, u32::MAX) {
            disposed_handle(g.running_disposed(), what);
        }
        handle.id
    };
    let value = if tracked {
        r::read(RustHost, id)
    } else if graph().needs_update(id) {
        let _guard = UntrackedGuard::enter();
        r::read(RustHost, id)
    } else {
        graph().value(id).clone()
    };
    let value = value.expect("a signal or memo holds a value");
    assert!(
        (*value).type_id() == ty,
        "a handle reads the type it was made with"
    );
    ReadValue(ManuallyDrop::new(value))
}

/// A value read out of the graph, released out of line.
struct ReadValue(ManuallyDrop<Rc<dyn Any>>);

impl ReadValue {
    fn as_ptr(&self) -> *const dyn Any {
        Rc::as_ptr(&self.0)
    }
}

impl Drop for ReadValue {
    #[inline(never)]
    fn drop(&mut self) {
        // SAFETY: dropped once, here.
        unsafe { ManuallyDrop::drop(&mut self.0) }
    }
}

fn compare<T: PartialEq + 'static>(a: &dyn Any, b: &dyn Any) -> bool {
    match both_of(a, b, TypeId::of::<T>()) {
        // SAFETY: `both_of` checked that both are `T`s.
        Ok((a, b)) => unsafe { *a.cast::<T>() == *b.cast::<T>() },
        Err(equal) => equal,
    }
}

#[inline(never)]
fn both_of(a: &dyn Any, b: &dyn Any, ty: TypeId) -> Result<(*const (), *const ()), bool> {
    match (a.type_id() == ty, b.type_id() == ty) {
        (true, true) => Ok((
            (a as *const dyn Any).cast::<()>(),
            (b as *const dyn Any).cast::<()>(),
        )),
        (true, false) | (false, true) => Err(false),
        (false, false) => Err(true),
    }
}

/// Runs `f` now and again whenever what it read changes, after the
/// bindings of the change are updated. Owned by the current owner.
#[track_caller]
pub fn effect(f: impl Fn() + 'static) {
    let func: Func = Rc::new(move |_| {
        f();
        None
    });
    make_effect(Kind::UserEffect, func, Some(std::panic::Location::caller()));
}

/// A binding: runs `f` now and again whenever what it read changes, before
/// user effects. Use this for view/element updates so user effects observe
/// the updated UI state.
#[track_caller]
pub fn render_effect(f: impl Fn() + 'static) {
    let func: Func = Rc::new(move |_| {
        f();
        None
    });
    make_effect(Kind::Effect, func, Some(std::panic::Location::caller()));
}

#[inline(never)]
fn make_effect(kind: Kind, func: Func, at: Option<&'static std::panic::Location<'static>>) -> u32 {
    r::effect_at(RustHost, kind, func, None, at)
}

/// Runs `f` before the current owner runs again or is disposed.
pub fn cleanup(f: impl FnOnce() + 'static) {
    if let Err(f) = graph().on_cleanup(Box::new(f) as Box<dyn FnOnce()>)
        && graph().owner() == r::DISPOSED
    {
        <RustHost as r::Host>::run_cleanup(RustHost, f);
    }
}

/// Ends a reactive update round when dropped, flushing queued updates and
/// effects on normal return and unwind alike.
struct BatchGuard(Option<bool>);

impl BatchGuard {
    #[inline(never)]
    fn enter() -> Self {
        Self(r::begin_updates(RustHost, false))
    }
}

impl Drop for BatchGuard {
    #[inline(never)]
    fn drop(&mut self) {
        if let Some(wait) = self.0 {
            r::end_updates(RustHost, wait);
        }
    }
}

/// Runs `f`; its writes notify together at its end.
pub fn batch<R>(f: impl FnOnce() -> R) -> R {
    let _guard = BatchGuard::enter();
    f()
}

/// Restores the listener saved on entering an untracked scope, on normal
/// return and unwind alike.
pub(crate) struct UntrackedGuard(r::SavedOwner);

impl UntrackedGuard {
    #[inline(never)]
    pub(crate) fn enter() -> Self {
        Self(r::enter_listener(RustHost, r::NONE))
    }
}

impl Drop for UntrackedGuard {
    #[inline(never)]
    fn drop(&mut self) {
        r::leave_listener(RustHost, self.0);
    }
}

/// Runs `f` without subscribing to what it reads.
pub fn untracked<R>(f: impl FnOnce() -> R) -> R {
    let _guard = UntrackedGuard::enter();
    f()
}

/// Flushes any queued updates and effects immediately.
pub fn flush() {
    r::flush(RustHost);
}

/// Provides `value` to what the current owner makes from now on, however
/// deep; [`use_context`] finds the nearest of its type.
pub fn provide_context<T: Clone + 'static>(value: T) {
    let value: Rc<dyn Any> = Rc::new(value);
    let replaced = graph().provide((TypeId::of::<T>(), value));
    drop(replaced);
}

/// The nearest value of type `T` provided above the current owner.
pub fn use_context<T: Clone + 'static>() -> Option<T> {
    let mut frame = graph().context();
    while let Some(f) = frame {
        if f.data.0 == TypeId::of::<T>() {
            return f.data.1.downcast_ref::<T>().cloned();
        }
        frame = f.parent.clone();
    }
    None
}

/// The current owner, or [`Owner::detached`] if no runtime is entered.
pub fn current_owner() -> Owner {
    Owner::current_or_detached()
}
