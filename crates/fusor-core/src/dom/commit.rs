//! Fallible browser setup runs after the complete prepared subtree is valid,
//! before activating resources. Child commits join their prepared ancestor.
use super::{JsValue, Scope};
use crate::OwnerHandle;
use std::{
    cell::{Cell, RefCell},
    sync::atomic::{AtomicBool, Ordering},
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    Preparation,
    Activation,
}

struct Action {
    owner: OwnerHandle,
    stage: Stage,
    setup: Box<dyn FnOnce() -> Result<(), JsValue>>,
}

struct CommitHooks {
    is_idle: fn() -> bool,
    run: fn(&OwnerHandle, Stage) -> Result<(), JsValue>,
}

const HOOKS: CommitHooks = CommitHooks {
    is_idle: queue_is_empty,
    run: run_queue,
};

static COMMIT_QUEUE_USED: AtomicBool = AtomicBool::new(false);

thread_local! {
    static ACTIVE_HOOKS: Cell<Option<&'static CommitHooks>> = const { Cell::new(None) };
    static QUEUE: RefCell<Vec<Action>> = const { RefCell::new(Vec::new()) };
}

fn queue_is_empty() -> bool {
    QUEUE.with_borrow(Vec::is_empty)
}

/// No prepared scope has setup left to finish.
#[inline]
pub(super) fn is_idle() -> bool {
    !COMMIT_QUEUE_USED.load(Ordering::Relaxed)
        || ACTIVE_HOOKS.get().is_none_or(|hooks| (hooks.is_idle)())
}

#[inline]
fn run(owner: &OwnerHandle, stage: Stage) -> Result<(), JsValue> {
    if !COMMIT_QUEUE_USED.load(Ordering::Relaxed) {
        return Ok(());
    }
    match ACTIVE_HOOKS.get() {
        Some(hooks) => (hooks.run)(owner, stage),
        None => Ok(()),
    }
}

fn run_queue(owner: &OwnerHandle, stage: Stage) -> Result<(), JsValue> {
    let pending = QUEUE.with_borrow_mut(std::mem::take);
    let (ready, waiting): (Vec<_>, Vec<_>) = pending
        .into_iter()
        .filter(|action| !action.owner.is_disposed())
        .partition(|action| {
            action.stage == stage && action.owner.is_within(owner) && action.owner.is_mount_ready()
        });
    if !waiting.is_empty() {
        QUEUE.with_borrow_mut(|queue| queue.extend(waiting));
    }
    for action in ready {
        if !action.owner.is_disposed() {
            (action.setup)()?;
        }
    }
    Ok(())
}

impl Scope {
    pub(super) fn prepare_queue(&mut self, parent: Option<&OwnerHandle>) {
        self.mount_parent = parent.cloned();
    }

    /// Internal integration boundary for fallible browser setup. The callback
    /// must arrange rollback on owner disposal if later setup fails. Captures
    /// should not keep a disposed component or integration alive.
    #[doc(hidden)]
    pub fn before_commit(
        &mut self,
        setup: impl FnOnce() -> Result<(), JsValue> + 'static,
    ) -> Result<(), JsValue> {
        self.enqueue_setup(Stage::Preparation, Box::new(setup), &HOOKS)
    }

    /// Acquire an exclusive browser resource after the previous view retires,
    /// before this subtree activates. Failure cannot restore the retired view;
    /// register fallible validation with `before_commit` instead. The callback
    /// must arrange rollback on owner disposal if later activation setup fails.
    #[doc(hidden)]
    pub fn before_activate(
        &mut self,
        setup: impl FnOnce() -> Result<(), JsValue> + 'static,
    ) -> Result<(), JsValue> {
        self.enqueue_setup(Stage::Activation, Box::new(setup), &HOOKS)
    }

    fn enqueue_setup(
        &mut self,
        stage: Stage,
        setup: Box<dyn FnOnce() -> Result<(), JsValue>>,
        hooks: &'static CommitHooks,
    ) -> Result<(), JsValue> {
        if self.owner.is_disposed() {
            return Err(JsValue::from_str("cannot initialize a disposed component"));
        }
        if self.owner.is_active() {
            return setup();
        }
        COMMIT_QUEUE_USED.store(true, Ordering::Relaxed);
        ACTIVE_HOOKS.set(Some(hooks));
        QUEUE.with_borrow_mut(|queue| {
            queue.push(Action {
                owner: self.owner(),
                stage,
                setup,
            });
        });
        Ok(())
    }

    /// Finish fallible setup without activating the component's resources.
    /// Used before replacing a previous view.
    #[doc(hidden)]
    pub fn finish_prepare(&self) -> Result<(), JsValue> {
        if self.owner.is_disposed() {
            return Err(JsValue::from_str("cannot commit a disposed component"));
        }
        self.owner.mark_mount_ready();
        if self
            .mount_parent
            .as_ref()
            .is_some_and(|parent| !parent.is_active())
        {
            return Ok(());
        }
        self.finish_prepare_subtree()
    }

    /// Finish this prepared subtree inside an externally owned transaction.
    /// Unlike finish_prepare, an inactive parent does not defer fallible setup.
    /// The caller must keep work inactive until all participants can commit.
    pub fn finish_prepare_subtree(&self) -> Result<(), JsValue> {
        if self.owner.is_disposed() {
            return Err(JsValue::from_str("cannot prepare a disposed subtree"));
        }
        self.owner.mark_mount_ready();
        run(&self.owner(), Stage::Preparation)?;
        if self.owner.is_disposed() {
            return Err(JsValue::from_str(
                "component disposed during initialization",
            ));
        }
        Ok(())
    }

    /// Finish browser setup and activate owned work. Prepared ancestors still
    /// gate activation. Failure is returned to the mounting caller.
    pub fn try_commit(&self) -> Result<(), JsValue> {
        // Reconciliation revisits retained scopes. An active scope has already
        // prepared and committed, but new descendants can share its setup queue.
        // Only skip preparation when there is no pending setup anywhere in it.
        if self.owner.is_active() && is_idle() {
            return Ok(());
        }
        self.finish_prepare()?;
        if self
            .mount_parent
            .as_ref()
            .is_none_or(|parent| parent.is_active())
        {
            run(&self.owner(), Stage::Activation)?;
        }
        self.owner.commit();
        if self.owner.is_disposed() {
            return Err(JsValue::from_str("component disposed during activation"));
        }
        Ok(())
    }
}
