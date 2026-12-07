//! Shared integration machinery for independently maintained renderers.
use crate::OwnerHandle;
use std::{
    any::{Any, TypeId},
    cell::{Cell, RefCell},
    rc::Rc,
    sync::atomic::{AtomicBool, Ordering},
};

/// Version of the renderer integration contract.
pub const VERSION: u32 = 2;

/// The construction handoff used by generated components. Mounting, publication
/// and cleanup remain renderer responsibilities; state must outlive its bindings.
pub trait Scope {
    fn owner(&self) -> OwnerHandle;
    fn retain_state<T: 'static>(&mut self, state: T) -> Rc<T>;

    /// Explicit candidate preparation defers constructor effects until activation.
    /// Ordinary mounting preserves their immediate execution.
    fn prepares_effects(&self) -> bool {
        false
    }
}

/// Construct and retain state after the renderer has validated its template.
/// This neither activates the owner nor publishes the scope. Callers control
/// reactive tracking around preparation and dispose failed candidate scopes.
pub fn construct<S: Scope, T: 'static, E>(
    scope: &mut S,
    make: impl FnOnce(OwnerHandle) -> Result<T, E>,
) -> Result<Rc<T>, E> {
    let state = if scope.prepares_effects() {
        crate::coherence::prepare_state(scope.owner(), make)?
    } else {
        make(scope.owner())?
    };
    Ok(scope.retain_state(state))
}

type Factory<S, E> = dyn Fn(&OwnerHandle) -> Result<S, E>;
type NamedFactories<S, E> = Vec<(&'static str, Rc<Factory<S, E>>)>;

/// A captured child fragment. Its renderer supplies placement and ownership.
pub struct Children<S, E> {
    factory: Option<Rc<Factory<S, E>>>,
    named: Option<Rc<NamedFactories<S, E>>>,
}

impl<S, E> Clone for Children<S, E> {
    fn clone(&self) -> Self {
        Self {
            factory: self.factory.clone(),
            named: self.named.clone(),
        }
    }
}

impl<S, E> Default for Children<S, E> {
    fn default() -> Self {
        Self {
            factory: None,
            named: None,
        }
    }
}

struct IncomingHooks {
    take: fn(TypeId) -> Option<Box<dyn Any>>,
    restore: fn(TypeId, Box<dyn Any>),
}

const INCOMING_HOOKS: IncomingHooks = IncomingHooks {
    take: take_erased,
    restore: restore_erased,
};

static CHILDREN_USED: AtomicBool = AtomicBool::new(false);

thread_local! {
    static HOOKS: Cell<Option<&'static IncomingHooks>> = const { Cell::new(None) };
    static INCOMING: RefCell<Vec<(TypeId, Box<dyn Any>)>> = const { RefCell::new(Vec::new()) };
}

fn take_erased(key: TypeId) -> Option<Box<dyn Any>> {
    INCOMING.with_borrow_mut(|incoming| {
        let index = incoming.iter().position(|(existing, _)| *existing == key)?;
        Some(incoming.swap_remove(index).1)
    })
}

fn restore_erased(key: TypeId, value: Box<dyn Any>) {
    let displaced = INCOMING.with_borrow_mut(|incoming| {
        if let Some((_, slot)) = incoming.iter_mut().find(|(existing, _)| *existing == key) {
            Some(std::mem::replace(slot, value))
        } else {
            incoming.push((key, value));
            None
        }
    });
    drop(displaced);
}

impl<S: 'static, E: 'static> Children<S, E> {
    pub fn new(make: impl Fn(&OwnerHandle) -> Result<S, E> + 'static) -> Self {
        Self {
            factory: Some(Rc::new(make)),
            ..Self::default()
        }
    }

    /// Replace named fragments with these fragments' unnamed factories.
    /// Unplaced fragments never run; names omitted here are removed.
    pub fn with_named(mut self, slots: impl IntoIterator<Item = (&'static str, Self)>) -> Self {
        let mut named: NamedFactories<S, E> = Vec::new();
        for (name, child) in slots {
            let Some(factory) = child.factory else {
                continue;
            };
            if let Some((_, existing)) = named.iter_mut().find(|(existing, _)| *existing == name) {
                *existing = factory;
            } else {
                named.push((name, factory));
            }
        }
        self.named = (!named.is_empty()).then(|| Rc::new(named));
        self
    }

    /// Select a named fragment; an omitted name supplies empty children.
    pub fn named(&self, name: &str) -> Self {
        Self {
            factory: self.named.as_ref().and_then(|slots| {
                slots
                    .iter()
                    .find(|(slot, _)| *slot == name)
                    .map(|(_, factory)| factory.clone())
            }),
            ..Self::default()
        }
    }

    /// Take the children supplied to the component currently being constructed.
    pub fn take() -> Self {
        if !CHILDREN_USED.load(Ordering::Relaxed) {
            return Self::default();
        }
        let Some(hooks) = HOOKS.get() else {
            return Self::default();
        };
        (hooks.take)(TypeId::of::<Self>())
            .map(|value| *value.downcast::<Self>().expect("children context type"))
            .unwrap_or_default()
    }

    /// Consume any supplied children when a component has no `<Children>` slots.
    #[doc(hidden)]
    #[inline]
    pub fn discard() {
        if !CHILDREN_USED.load(Ordering::Relaxed) {
            return;
        }
        if let Some(hooks) = HOOKS.get() {
            drop((hooks.take)(TypeId::of::<Self>()));
        }
    }

    /// Run `run` with no supplied children, without linking incoming-children
    /// storage when the binary never passes children.
    #[doc(hidden)]
    pub fn without<R>(run: impl FnOnce() -> R) -> R {
        if !CHILDREN_USED.load(Ordering::Relaxed) {
            return run();
        }
        struct Restore {
            key: TypeId,
            restore: fn(TypeId, Box<dyn Any>),
            previous: Option<Box<dyn Any>>,
        }
        impl Drop for Restore {
            fn drop(&mut self) {
                if let Some(previous) = self.previous.take() {
                    (self.restore)(self.key, previous);
                }
            }
        }
        let Some(hooks) = HOOKS.get() else {
            return run();
        };
        let key = TypeId::of::<Self>();
        let _restore = Restore {
            key,
            restore: hooks.restore,
            previous: (hooks.take)(key),
        };
        run()
    }

    /// Supply children during construction, restoring the previous context on unwind.
    /// Different scope/error types have independent contexts.
    pub fn with<R>(&self, run: impl FnOnce() -> R) -> R {
        struct Restore<S: 'static, E: 'static>(Option<Children<S, E>>);
        impl<S: 'static, E: 'static> Drop for Restore<S, E> {
            fn drop(&mut self) {
                drop(Children::replace(self.0.take()));
            }
        }
        let supplied = (self.factory.is_some() || self.named.is_some()).then(|| self.clone());
        if supplied.is_some() {
            CHILDREN_USED.store(true, Ordering::Relaxed);
            HOOKS.set(Some(&INCOMING_HOOKS));
        }
        let _restore = Restore(Self::replace(supplied));
        run()
    }

    pub fn prepare(&self, parent: &OwnerHandle) -> Result<Option<S>, E> {
        self.factory.as_ref().map(|make| make(parent)).transpose()
    }

    fn replace(value: Option<Self>) -> Option<Self> {
        let key = TypeId::of::<Self>();
        let previous = INCOMING.with_borrow_mut(|incoming| {
            let position = incoming.iter().position(|(existing, _)| *existing == key);
            match (position, value) {
                (Some(index), Some(value)) => {
                    Some(std::mem::replace(&mut incoming[index].1, Box::new(value)))
                }
                (Some(index), None) => Some(incoming.swap_remove(index).1),
                (None, Some(value)) => {
                    incoming.push((key, Box::new(value)));
                    None
                }
                (None, None) => None,
            }
        });
        // Factory captures may reenter rendering when dropped; release the map first.
        previous.map(|value| *value.downcast::<Self>().expect("children context type"))
    }
}
