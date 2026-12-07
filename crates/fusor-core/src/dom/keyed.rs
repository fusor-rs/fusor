use super::{ElementTarget, JsValue, Scope, hydration, reconcile, strings};
use crate::{Signal, signal, untrack};
use wasm_bindgen::JsCast;
use web_sys::Element;

type EncodeKey<K> = dyn Fn(&K) -> Result<String, JsValue>;

/// Key extraction and serialization used to match server-rendered rows.
#[doc(hidden)]
pub struct HydratedKeys<F, E> {
    pub key: F,
    pub encode: E,
}

impl Scope {
    /// Reconcile a list by stable keys, retaining nodes, focus, and row scopes.
    /// `render` runs once per inserted key. The row signal delivers later values.
    /// This binding owns the container's children. Duplicate keys are errors.
    pub fn keyed<T, K>(
        &mut self,
        target: impl ElementTarget,
        items: impl Fn() -> Vec<T> + 'static,
        key: impl Fn(&T) -> K + 'static,
        render: impl Fn(Signal<T>) -> Result<Scope, JsValue> + 'static,
    ) -> Result<(), JsValue>
    where
        T: Clone + PartialEq + 'static,
        K: Ord + Clone + 'static,
    {
        self.keyed_inner::<T, K, false>(
            target,
            items,
            key,
            RowFactory {
                render: Box::new(render),
                encode: None,
            },
        )
    }

    /// Generated shared templates carry serialized row identities in native HTML.
    #[doc(hidden)]
    pub fn keyed_hydrated<T, K>(
        &mut self,
        target: impl ElementTarget,
        items: impl Fn() -> Vec<T> + 'static,
        keys: HydratedKeys<
            impl Fn(&T) -> K + 'static,
            impl Fn(&K) -> Result<String, JsValue> + 'static,
        >,
        render: impl Fn(Signal<T>) -> Result<Scope, JsValue> + 'static,
    ) -> Result<(), JsValue>
    where
        T: Clone + PartialEq + 'static,
        K: Ord + Clone + 'static,
    {
        self.keyed_inner::<T, K, true>(
            target,
            items,
            keys.key,
            RowFactory {
                render: Box::new(render),
                encode: Some(Box::new(keys.encode)),
            },
        )
    }

    fn keyed_inner<T, K, const HYDRATED: bool>(
        &mut self,
        target: impl ElementTarget,
        items: impl Fn() -> Vec<T> + 'static,
        key: impl Fn(&T) -> K + 'static,
        factory: RowFactory<T, K>,
    ) -> Result<(), JsValue>
    where
        T: Clone + PartialEq + 'static,
        K: Ord + Clone + 'static,
    {
        let hydrating = HYDRATED && self.is_hydrating();
        let mut list = KeyedRows::<T, K, HYDRATED> {
            dom: KeyedDom {
                container: target.resolve(self)?,
                scopes: Vec::new(),
                initialized: false,
                settled: false,
                hydrating,
            },
            states: Vec::new(),
            order: Vec::new(),
            factory,
        };
        self.bind(move || {
            let items = items();
            untrack(|| {
                let keys = items.iter().map(&key).collect();
                list.update(items, keys)
            })
        })
    }
}

type RenderRow<T> = dyn Fn(Signal<T>) -> Result<Scope, JsValue>;

struct RowFactory<T, K> {
    render: Box<RenderRow<T>>,
    encode: Option<Box<EncodeKey<K>>>,
}

/// Non-generic DOM state shared by every keyed list regardless of item/key types.
struct KeyedDom {
    container: Element,
    scopes: Vec<Scope>,
    initialized: bool,
    settled: bool,
    hydrating: bool,
}

struct PendingDom {
    focused: JsValue,
    fresh_indices: Option<Vec<usize>>,
}

struct ApplyBatch<'a> {
    retained: &'a [usize],
    removed_sorted: &'a [usize],
    fresh_scopes: Vec<Scope>,
}

impl KeyedDom {
    #[inline(never)]
    fn begin_apply(
        &mut self,
        focused: JsValue,
        batch: ApplyBatch<'_>,
        on_detached: &mut dyn FnMut(usize),
    ) -> Result<PendingDom, JsValue> {
        for scope in &batch.fresh_scopes {
            scope.finish_prepare()?;
        }
        initialize_container(&self.container, &mut self.initialized, self.hydrating);
        let mut prev_scopes: Vec<_> = std::mem::take(&mut self.scopes)
            .into_iter()
            .map(Some)
            .collect();
        for &index in batch.removed_sorted {
            if let Some(scope) = prev_scopes[index].take() {
                scope.remove_nodes();
                on_detached(index);
                drop(scope);
            }
        }
        let was_settled = self.settled;
        self.settled = false;
        let mut fresh_scopes = batch.fresh_scopes.into_iter();
        let mut next_scopes = Vec::with_capacity(batch.retained.len());
        let mut fresh_indices = Vec::new();
        for (index, &position) in batch.retained.iter().enumerate() {
            let scope = match position {
                reconcile::NEW => {
                    if was_settled {
                        fresh_indices.push(index);
                    }
                    fresh_scopes.next().expect("staged scope")
                }
                position => prev_scopes[position].take().expect("retained scope"),
            };
            next_scopes.push(scope);
        }
        self.scopes = next_scopes;
        Ok(PendingDom {
            focused,
            fresh_indices: was_settled.then_some(fresh_indices),
        })
    }

    #[inline(never)]
    fn finish_apply(&mut self, pending: PendingDom, positions: &[usize]) -> Result<(), JsValue> {
        let stationary = reconcile::stationary(positions);
        position_scopes(&self.container, &self.scopes, &stationary)?;
        commit_scopes(&self.scopes, pending.fresh_indices);
        self.settled = true;
        strings::restore_focus(&self.container, &pending.focused)
    }

    #[inline(never)]
    fn sorted_indices(&self, less: &mut dyn FnMut(usize, usize) -> bool) -> Vec<usize> {
        let mut indices: Vec<usize> = (0..self.scopes.len()).collect();
        reconcile::sort_indices(&mut indices, less);
        indices
    }

    #[inline(never)]
    fn drop_in_order(&mut self, indices: &[usize], on_drop: &mut dyn FnMut(usize)) {
        let mut scopes: Vec<_> = std::mem::take(&mut self.scopes)
            .into_iter()
            .map(Some)
            .collect();
        for &index in indices {
            on_drop(index);
            drop(scopes[index].take());
        }
    }
}

struct KeyedRows<T, K: Ord, const HYDRATED: bool> {
    dom: KeyedDom,
    states: Vec<Signal<T>>,
    order: Vec<K>,
    factory: RowFactory<T, K>,
}

impl<T, K: Ord, const HYDRATED: bool> Drop for KeyedRows<T, K, HYDRATED> {
    fn drop(&mut self) {
        if self.dom.scopes.len() <= 1 {
            return;
        }
        let indices = self
            .dom
            .sorted_indices(&mut |a, b| self.order[a] < self.order[b]);
        if std::mem::needs_drop::<K>() {
            let mut keys: Vec<_> = std::mem::take(&mut self.order)
                .into_iter()
                .map(Some)
                .collect();
            self.dom
                .drop_in_order(&indices, &mut |index| drop(keys[index].take()));
        } else {
            self.dom.drop_in_order(&indices, &mut |_| {});
        }
    }
}

struct PreparedRows<T> {
    scopes: Vec<Scope>,
    states: Vec<Signal<T>>,
    adopted_positions: Option<Vec<usize>>,
}

impl<T, K, const HYDRATED: bool> KeyedRows<T, K, HYDRATED>
where
    T: Clone + PartialEq + 'static,
    K: Ord + Clone + 'static,
{
    fn update(&mut self, items: Vec<T>, keys: Vec<K>) -> Result<(), JsValue> {
        let reconcile::EditPlan {
            positions: retained,
            mut removed,
        } = reconcile::plan(&self.order, &keys)
            .map_err(|()| JsValue::from_str("fusor: duplicate key in list"))?;
        let focused = strings::capture_focus(&self.dom.container);
        let staged = if HYDRATED {
            let native_rows = self.native_rows(&keys)?;
            self.prepare_rows(&items, &retained, &native_rows)?
        } else {
            self.prepare_rows(&items, &retained, &[])?
        };
        // Detach and drop removed rows in ascending key order, dropping each key
        // after native detachment and before its row cleanup.
        if removed.len() > 1 {
            reconcile::sort_indices(&mut removed, &mut |a, b| self.order[a] < self.order[b]);
        }
        let batch = ApplyBatch {
            retained: &retained,
            removed_sorted: &removed,
            fresh_scopes: staged.scopes,
        };
        let pending = if !removed.is_empty() && std::mem::needs_drop::<K>() {
            let mut prev_order: Vec<_> = std::mem::replace(&mut self.order, keys)
                .into_iter()
                .map(Some)
                .collect();
            self.dom
                .begin_apply(focused, batch, &mut |index| drop(prev_order[index].take()))?
        } else {
            self.order = keys;
            self.dom.begin_apply(focused, batch, &mut |_| {})?
        };
        let mut fresh_states = staged.states.into_iter();
        let mut next_states = Vec::with_capacity(self.order.len());
        for (&position, item) in retained.iter().zip(items) {
            let state = match position {
                reconcile::NEW => fresh_states.next().expect("staged state"),
                position => {
                    let state = self.states[position].clone();
                    state.set(item);
                    state
                }
            };
            next_states.push(state);
        }
        self.states = next_states;
        let positions = staged.adopted_positions.as_deref().unwrap_or(&retained);
        self.dom.finish_apply(pending, positions)
    }

    fn native_rows(&self, keys: &[K]) -> Result<Vec<hydration::Target>, JsValue> {
        if !HYDRATED || !self.dom.hydrating || self.dom.initialized {
            return Ok(Vec::new());
        }
        let encode =
            self.factory.encode.as_ref().ok_or_else(|| {
                JsValue::from_str("hydrated lists require generated key metadata")
            })?;
        adopt_native_rows(&self.dom.container, keys.len(), &mut |index| {
            encode(&keys[index])
        })
    }

    fn prepare_rows(
        &self,
        items: &[T],
        retained: &[usize],
        native_rows: &[hydration::Target],
    ) -> Result<PreparedRows<T>, JsValue> {
        // Stage and validate every scope before changing the visible list.
        let mut staged = PreparedRows {
            scopes: Vec::new(),
            states: Vec::new(),
            adopted_positions: (HYDRATED && !native_rows.is_empty()).then(|| retained.to_vec()),
        };
        for (index, item) in items.iter().enumerate() {
            if retained[index] != reconcile::NEW {
                continue;
            }
            let state = signal(item.clone());
            let scope = if HYDRATED {
                let native = native_rows.get(index);
                let scope = hydration::with_target(native.cloned(), || {
                    (self.factory.render)(state.clone())
                })?;
                // Adopted rows already occupy their final positions.
                if native.is_some() {
                    if let Some(positions) = &mut staged.adopted_positions {
                        positions[index] = index;
                    }
                }
                scope
            } else {
                (self.factory.render)(state.clone())?
            };
            staged.scopes.push(scope);
            staged.states.push(state);
        }
        Ok(staged)
    }
}

#[inline(never)]
fn adopt_native_rows(
    container: &Element,
    total: usize,
    encode: &mut dyn FnMut(usize) -> Result<String, JsValue>,
) -> Result<Vec<hydration::Target>, JsValue> {
    // Compare every row natively in one call using UTF-16 length-prefixed keys.
    // Keys encode in order: a failed encoding is reported after the rows before
    // it and its own row are checked, as when comparing one row at a time.
    let mut encoded = String::new();
    let mut failure = None;
    let mut count = 0u32;
    for index in 0..total {
        match encode(index) {
            Ok(value) => {
                let utf16_len = if value.is_ascii() {
                    value.len()
                } else {
                    value.encode_utf16().count()
                };
                crate::template::push_usize(&mut encoded, utf16_len);
                encoded.push(':');
                encoded.push_str(&value);
                count += 1;
            }
            Err(error) => {
                failure = Some(error);
                break;
            }
        }
    }
    let rows = strings::server_rows(container, &encoded, count, failure.is_none())?;
    if let Some(error) = failure {
        return Err(error);
    }
    if rows.length() == count {
        return Ok((0..count)
            .map(|index| hydration::Target::Root(rows.get(index).unchecked_into()))
            .collect());
    }
    Ok((0..count)
        .map(|index| {
            let start = rows.get(index * 2);
            let end = rows.get(index * 2 + 1);
            if end.is_undefined() {
                hydration::Target::Root(start.unchecked_into())
            } else {
                hydration::Target::Range(super::MountPoint {
                    start: start.unchecked_into(),
                    end: end.unchecked_into(),
                })
            }
        })
        .collect())
}

#[inline(never)]
fn initialize_container(container: &Element, initialized: &mut bool, hydrating: bool) {
    if *initialized {
        return;
    }
    if !hydrating {
        #[cfg(feature = "islands")]
        super::delivery::dispose_tree(container);
        container.set_text_content(None);
    }
    *initialized = true;
}

#[inline(never)]
fn position_scopes(
    container: &Element,
    scopes: &[Scope],
    stationary: &[bool],
) -> Result<(), JsValue> {
    for (index, keep) in stationary.iter().enumerate().rev() {
        if !keep {
            let anchor = scopes.get(index + 1).map(Scope::first_node);
            scopes[index].insert_before(container, anchor)?;
        }
    }
    Ok(())
}

#[inline(never)]
fn commit_scopes(scopes: &[Scope], fresh_indices: Option<Vec<usize>>) {
    let idle = super::commit::is_idle();
    match fresh_indices.filter(|_| idle) {
        Some(indices) => {
            for index in indices {
                scopes[index].commit();
            }
        }
        None => {
            for scope in scopes {
                scope.commit();
            }
        }
    }
}
