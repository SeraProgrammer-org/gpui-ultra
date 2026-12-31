//! Owners: lifetimes for everything created in the reactive graph.

use std::fmt;

use crate::{
    host::{RustHost, graph, try_graph},
    reactive::{self as r, DISPOSED, NONE},
};

/// An owner: signals, memos, effects, cleanups and context made under it
/// are disposed with it, last made first, then its cleanups run.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Owner(Option<Handle>);

impl fmt::Debug for Owner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Some(h) => write!(f, "Owner({})", h.id),
            None => f.write_str("Owner(none)"),
        }
    }
}

impl Owner {
    /// No owner: what is made under it lives until disposed itself.
    pub fn detached() -> Self {
        Owner(None)
    }

    pub(crate) fn of(graph: &r::Graph<RustHost>, id: u32) -> Self {
        if id == NONE || id == r::UNOWNED {
            Owner(None)
        } else if id == DISPOSED {
            Owner(Some(Handle { id, generation: 0 }))
        } else {
            Owner(Some(Handle::of(graph, id)))
        }
    }

    /// The owner of what runs now.
    pub fn current() -> Self {
        let g = graph();
        Self::of(g, g.owner())
    }

    /// The owner of what runs now, or [`Owner::detached`] if no runtime is
    /// entered.
    pub fn current_or_detached() -> Self {
        if try_graph().is_some() {
            Self::current()
        } else {
            Self::detached()
        }
    }

    /// Whether it is still live (not disposed).
    pub fn is_live(&self) -> bool {
        self.0.is_some_and(|h| try_graph().is_some_and(|_| h.live() && !graph().disposed(h.id)))
    }

    /// The graph's id of it: [`DISPOSED`] once it is disposed.
    pub(crate) fn graph_id(&self) -> u32 {
        match self.0 {
            Some(h) if self.is_live() => h.id,
            Some(_) => DISPOSED,
            None => NONE,
        }
    }

    /// Disposes it: what was made under it, the last made first, then its
    /// cleanups run, which still read and write its values.
    pub fn dispose(&self) {
        if let Some(h) = self.0
            && h.live()
        {
            r::dispose_owner(RustHost, h.id);
        }
    }

    /// Makes this root go with `owner` as well, before what `owner` made.
    /// Nothing when either is gone. Useful for tying a view's signal root
    /// to the lifetime of a GPUI entity.
    pub fn dispose_with(&self, owner: Owner) {
        if !self.is_live() || !owner.is_live() {
            return;
        }
        if let (Some(root), Some(keeper)) = (self.0, owner.0) {
            r::dispose_with(RustHost, root.id, keeper.id);
        }
    }

    /// Runs `f` under this owner, untracked (what it makes is this owner's;
    /// once it is disposed, what `f` makes is disposed at once).
    pub fn run<R>(&self, f: impl FnOnce() -> R) -> R {
        let _guard = OwnerRunGuard::enter(*self);
        f()
    }

    /// Runs `f` with this owner current, so what it makes is this owner's.
    /// Writes notify as they happen, as they do in listeners and tasks.
    pub fn scope<R>(&self, f: impl FnOnce() -> R) -> R {
        let _guard = ScopeGuard::enter(*self);
        f()
    }

}

/// A handle of a node: its index and generation.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) struct Handle {
    pub(crate) id: u32,
    pub(crate) generation: u32,
}

impl Handle {
    pub(crate) fn of(g: &r::Graph<RustHost>, id: u32) -> Self {
        Self {
            id,
            generation: g.generation(id),
        }
    }

    pub(crate) fn live(self) -> bool {
        graph().live(self.id, self.generation, u32::MAX)
    }

    /// The node, or a panic naming where the handle was made.
    #[track_caller]
    pub(crate) fn expect(self, what: &str) -> u32 {
        let g = graph();
        if !g.live(self.id, self.generation, u32::MAX) {
            crate::signal::disposed_handle(g.running_disposed(), what);
        }
        self.id
    }
}

/// Restores the owner, listener and update round of [`Owner::run`].
struct OwnerRunGuard {
    previous: (r::SavedOwner, r::SavedOwner),
    wait: Option<bool>,
}

impl OwnerRunGuard {
    #[inline(never)]
    fn enter(owner: Owner) -> Self {
        let previous = r::enter_owner_untracked(RustHost, owner.graph_id());
        let wait = r::begin_updates(RustHost, true);
        Self { previous, wait }
    }
}

impl Drop for OwnerRunGuard {
    #[inline(never)]
    fn drop(&mut self) {
        struct Leave((r::SavedOwner, r::SavedOwner));
        impl Drop for Leave {
            fn drop(&mut self) {
                r::leave_owner_untracked(RustHost, self.0);
            }
        }
        let _leave = Leave(self.previous);
        if let Some(wait) = self.wait {
            r::end_updates(RustHost, wait);
        }
    }
}

/// Restores the owner of [`Owner::scope`].
struct ScopeGuard(r::SavedOwner);

impl ScopeGuard {
    #[inline(never)]
    fn enter(owner: Owner) -> Self {
        Self(graph().enter_owner(owner.graph_id()))
    }
}

impl Drop for ScopeGuard {
    #[inline(never)]
    fn drop(&mut self) {
        graph().leave_owner(self.0);
    }
}

/// Restores the owner, listener and update round of [`create_root`], and
/// disposes the new root if its body unwinds.
struct RootGuard {
    owner: Owner,
    previous: (r::SavedOwner, r::SavedOwner),
    wait: Option<bool>,
    dispose_on_drop: bool,
}

impl RootGuard {
    #[inline(never)]
    fn enter() -> Self {
        let id = r::new_root(RustHost);
        let owner = Owner::of(graph(), id);
        let previous = r::enter_owner_untracked(RustHost, id);
        let wait = r::begin_updates(RustHost, true);
        Self {
            owner,
            previous,
            wait,
            dispose_on_drop: true,
        }
    }
}

impl Drop for RootGuard {
    #[inline(never)]
    fn drop(&mut self) {
        struct Leave((r::SavedOwner, r::SavedOwner));
        impl Drop for Leave {
            fn drop(&mut self) {
                r::leave_owner_untracked(RustHost, self.0);
            }
        }
        {
            let _leave = Leave(self.previous);
            if let Some(wait) = self.wait {
                r::end_updates(RustHost, wait);
            }
        }
        if self.dispose_on_drop {
            self.owner.dispose();
        }
    }
}

/// Runs `f` in a new root owner under the current one (it sees its context;
/// the current owner does not dispose it): the owner, to dispose, and `f`'s
/// result.
pub fn create_root<R>(f: impl FnOnce() -> R) -> (Owner, R) {
    let mut guard = RootGuard::enter();
    let result = f();
    guard.dispose_on_drop = false;
    (guard.owner, result)
}
