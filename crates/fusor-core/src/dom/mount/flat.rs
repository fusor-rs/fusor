//! Keep the protocol scan next to the DOM for all template shapes.
//! The bounded registry owns descriptor metadata and inert certificates, never
//! application nodes. Typed resolution and native bundle binding share its plans.
use super::{ElementHandle, MountPoint, Nodes, Scope, TemplateNodes};
use crate::dom::strings;
use crate::template::{
    ChildPolicy, ComponentId, ElementDescriptor, MountId, TemplateDescriptor,
    TextElementDescriptor, TextId,
};
use std::{cell::RefCell, rc::Rc};
use wasm_bindgen::{JsCast, JsValue, prelude::wasm_bindgen};
use web_sys::{Element, Event, Node};

#[wasm_bindgen(module = "/src/dom/mount/flat.js")]
extern "C" {
    #[wasm_bindgen(js_name = flatPlan)]
    fn create_plan(
        elements: &js_sys::Array,
        tags: &js_sys::Array,
        managed: &js_sys::Array,
        texts: &js_sys::Array,
        text_elements: &js_sys::Array,
        mounts: &js_sys::Array,
    ) -> JsValue;
    #[wasm_bindgen(catch, js_name = resolveTyped)]
    fn resolve_typed_js(
        plan: &JsValue,
        root: &Element,
        frag_start: Option<&Node>,
        frag_end: Option<&Node>,
        hydrating: bool,
        cached: bool,
        library: u32,
        index: u32,
        version_ok: bool,
    ) -> Result<js_sys::Array, JsValue>;
    #[wasm_bindgen(catch, js_name = resolveBindings)]
    fn resolve_bindings(
        plan: &JsValue,
        root: &Element,
        cached: bool,
        library: u32,
        index: u32,
        version_ok: bool,
    ) -> Result<JsValue, JsValue>;
    #[wasm_bindgen(js_name = mountTemplateOk)]
    fn mount_template_ok(
        plan: &JsValue,
        library: u32,
        index: u32,
        version: u32,
        version_ok: bool,
    ) -> bool;
    /// The result of the last `*Ok` call, or what it threw.
    #[wasm_bindgen(js_name = takeOutcome)]
    fn take_outcome() -> JsValue;
    #[wasm_bindgen(js_name = hydrateRootOk)]
    fn hydrate_root_ok(
        plan: &JsValue,
        root: &Element,
        library: u32,
        index: u32,
        version: u32,
        version_ok: bool,
    ) -> bool;
    #[wasm_bindgen(js_name = bindingText)]
    fn binding_text(nodes: &JsValue, index: u32, value: &str);
    #[wasm_bindgen(js_name = bindingIntegerText)]
    fn binding_integer_text(nodes: &JsValue, index: u32, value: f64);
    #[wasm_bindgen(js_name = bindingSetAttributeOk)]
    fn binding_set_attribute_ok(nodes: &JsValue, index: u32, name: &JsValue, value: &str) -> bool;
    #[wasm_bindgen(js_name = bindingSetIntegerAttributeOk)]
    fn binding_set_integer_attribute_ok(
        nodes: &JsValue,
        index: u32,
        name: &JsValue,
        value: f64,
    ) -> bool;
    #[wasm_bindgen(js_name = bindingRemoveAttributeOk)]
    fn binding_remove_attribute_ok(nodes: &JsValue, index: u32, name: &JsValue) -> bool;
    // All target types were validated before the user factory. Returning the
    // pinned handle must not re-check a prototype changed by that factory.
    #[wasm_bindgen(js_name = bindingElement)]
    fn binding_element(nodes: &JsValue, index: u32) -> Element;
    #[wasm_bindgen(catch, js_name = findDocumentRoot)]
    fn find_document_root_js(
        library: u32,
        index: u32,
        version: u32,
        kind: u8,
    ) -> Result<Element, JsValue>;
    #[wasm_bindgen(catch, js_name = checkServerIdentity)]
    fn check_server_identity_js(
        root: &Element,
        library: u32,
        index: u32,
        version: u32,
    ) -> Result<(), JsValue>;
    #[wasm_bindgen(catch, js_name = mountStatic)]
    fn mount_static_js(
        library: u32,
        index: u32,
        version: u32,
        version_ok: bool,
        kind: u8,
    ) -> Result<Element, JsValue>;
    #[cfg(feature = "islands")]
    #[wasm_bindgen(catch, js_name = hydrateStatic)]
    fn hydrate_static_js(
        root: &Element,
        library: u32,
        index: u32,
        version: u32,
        version_ok: bool,
    ) -> Result<(), JsValue>;
}

fn kind_code(kind: crate::template::RootKind) -> u8 {
    match kind {
        crate::template::RootKind::Existing => 0,
        crate::template::RootKind::Template => 1,
        crate::template::RootKind::Fragment => 2,
    }
}

pub(super) fn find_document_root(descriptor: &TemplateDescriptor) -> Result<Element, JsValue> {
    find_document_root_js(
        descriptor.component.library(),
        descriptor.component.index() as u32,
        descriptor.version,
        kind_code(descriptor.kind),
    )
}

pub(super) fn check_server_identity(
    descriptor: &TemplateDescriptor,
    root: &Element,
) -> Result<(), JsValue> {
    check_server_identity_js(
        root,
        descriptor.component.library(),
        descriptor.component.index() as u32,
        descriptor.version,
    )
}

pub(super) fn mount_static(descriptor: &TemplateDescriptor) -> Result<Element, JsValue> {
    mount_static_js(
        descriptor.component.library(),
        descriptor.component.index() as u32,
        descriptor.version,
        descriptor.version == crate::template::VERSION,
        kind_code(descriptor.kind),
    )
}

#[cfg(feature = "islands")]
pub(super) fn hydrate_static(
    descriptor: &TemplateDescriptor,
    root: &Element,
) -> Result<(), JsValue> {
    hydrate_static_js(
        root,
        descriptor.component.library(),
        descriptor.component.index() as u32,
        descriptor.version,
        descriptor.version == crate::template::VERSION,
    )
}
struct Plan {
    component: ComponentId,
    version: u32,
    elements: &'static [ElementDescriptor],
    texts: &'static [TextId],
    text_elements: &'static [TextElementDescriptor],
    mounts: &'static [MountId],
    native: JsValue,
}
thread_local! {
    static PLANS: RefCell<Vec<Rc<Plan>>> = const { RefCell::new(Vec::new()) };
}

fn push_js_usize(array: &js_sys::Array, value: usize) {
    array.push(&JsValue::from_f64(value as f64));
}

#[inline(never)]
fn plan(descriptor: &TemplateDescriptor, mounts: &'static [MountId]) -> Rc<Plan> {
    let matches = |plan: &Rc<Plan>| {
        plan.component == descriptor.component
            && plan.version == descriptor.version
            && std::ptr::eq(plan.elements, descriptor.elements)
            && std::ptr::eq(plan.texts, descriptor.texts)
            && std::ptr::eq(plan.text_elements, descriptor.text_elements)
            && std::ptr::eq(plan.mounts, mounts)
    };
    crate::dom::cached(&PLANS, 32, matches, || {
        let elements = js_sys::Array::new();
        let tags = js_sys::Array::new();
        let managed = js_sys::Array::new();
        for element in descriptor.elements {
            push_js_usize(&elements, element.id.index());
            tags.push(&JsValue::from_str(element.tag));
            managed.push(&JsValue::from_f64(
                if element.children == ChildPolicy::Managed {
                    1.0
                } else {
                    0.0
                },
            ));
        }
        let texts = js_sys::Array::new();
        for id in descriptor.texts {
            push_js_usize(&texts, id.index());
        }
        let text_elements = js_sys::Array::new();
        for text in descriptor.text_elements {
            push_js_usize(&text_elements, text.id.index());
            match text.host {
                Some(host) => push_js_usize(&text_elements, host.index()),
                None => {
                    text_elements.push(&JsValue::NULL);
                }
            }
            text_elements.push(&JsValue::from_str(text.tag));
        }
        let mount_ids = js_sys::Array::new();
        for id in mounts {
            push_js_usize(&mount_ids, id.index());
        }
        Rc::new(Plan {
            component: descriptor.component,
            version: descriptor.version,
            elements: descriptor.elements,
            texts: descriptor.texts,
            text_elements: descriptor.text_elements,
            mounts,
            native: create_plan(
                &elements,
                &tags,
                &managed,
                &texts,
                &text_elements,
                &mount_ids,
            ),
        })
    })
}

pub(super) fn resolve_bundle(
    descriptor: &TemplateDescriptor,
    root: &Element,
    cached: bool,
) -> Result<JsValue, JsValue> {
    let plan = plan(descriptor, &[]);
    resolve_bindings(
        &plan.native,
        root,
        cached,
        descriptor.component.library(),
        descriptor.component.index() as u32,
        descriptor.version == crate::template::VERSION,
    )
}

/// A `*Ok` host call's result: nothing, or what it threw.
fn outcome(ok: bool) -> Result<(), JsValue> {
    if ok { Ok(()) } else { Err(take_outcome()) }
}

fn binding_set_attribute(
    nodes: &JsValue,
    index: u32,
    name: &JsValue,
    value: &str,
) -> Result<(), JsValue> {
    outcome(binding_set_attribute_ok(nodes, index, name, value))
}

fn binding_set_integer_attribute(
    nodes: &JsValue,
    index: u32,
    name: &JsValue,
    value: f64,
) -> Result<(), JsValue> {
    outcome(binding_set_integer_attribute_ok(nodes, index, name, value))
}

fn binding_remove_attribute(nodes: &JsValue, index: u32, name: &JsValue) -> Result<(), JsValue> {
    outcome(binding_remove_attribute_ok(nodes, index, name))
}

/// Clone and resolve the document's template for a bundled flat descriptor in
/// one native call, returning the root and its binding bundle.
pub(super) fn mount_document_template(
    descriptor: &TemplateDescriptor,
) -> Result<(Element, JsValue), JsValue> {
    let plan = plan(descriptor, &[]);
    let mounted = mount_template_ok(
        &plan.native,
        descriptor.component.library(),
        descriptor.component.index() as u32,
        descriptor.version,
        descriptor.version == crate::template::VERSION,
    );
    let nodes = take_outcome();
    if !mounted {
        return Err(nodes);
    }
    let targets =
        descriptor.elements.len() + descriptor.texts.len() + descriptor.text_elements.len();
    let root = binding_element(&nodes, targets as u32);
    Ok((root, nodes))
}

/// Adopt a server-rendered root of a bundled flat descriptor in one native
/// call: identity, descriptor version, complete validation, then marking.
pub(super) fn hydrate_root(
    descriptor: &TemplateDescriptor,
    root: &Element,
) -> Result<JsValue, JsValue> {
    let plan = plan(descriptor, &[]);
    let hydrated = hydrate_root_ok(
        &plan.native,
        root,
        descriptor.component.library(),
        descriptor.component.index() as u32,
        descriptor.version,
        descriptor.version == crate::template::VERSION,
    );
    let nodes = take_outcome();
    if hydrated { Ok(nodes) } else { Err(nodes) }
}

#[inline(never)]
pub(super) fn resolve_typed(
    descriptor: &TemplateDescriptor,
    expected_mounts: &'static [MountId],
    scope: &Scope,
    cached: bool,
) -> Result<TemplateNodes, JsValue> {
    let plan = plan(descriptor, expected_mounts);
    let (frag_start, frag_end) = match scope.fragment() {
        Some(point) => (Some(&point.start), Some(&point.end)),
        None => (None, None),
    };
    let nodes = resolve_typed_js(
        &plan.native,
        &scope.root,
        frag_start,
        frag_end,
        scope.is_hydrating(),
        cached,
        descriptor.component.library(),
        descriptor.component.index() as u32,
        descriptor.version == crate::template::VERSION,
    )?;
    let mut elements = Nodes::new();
    for (index, element) in descriptor.elements.iter().enumerate() {
        let node = nodes.get(index as u32);
        let handle = if element.tag == "input" {
            ElementHandle::Input(node.unchecked_into())
        } else {
            ElementHandle::Element(node.unchecked_into())
        };
        elements.insert(element.id.index(), handle);
    }
    let text_offset = descriptor.elements.len() as u32;
    let mut texts = Nodes::new();
    for (index, id) in descriptor.texts.iter().enumerate() {
        texts.insert(
            id.index(),
            nodes.get(text_offset + index as u32).unchecked_into(),
        );
    }
    let host_offset = text_offset + descriptor.texts.len() as u32;
    for (index, expected) in descriptor.text_elements.iter().enumerate() {
        texts.insert(
            expected.id.index(),
            nodes.get(host_offset + index as u32).unchecked_into(),
        );
    }
    let mount_offset = host_offset + descriptor.text_elements.len() as u32;
    let mut mounts = Nodes::new();
    for (index, id) in expected_mounts.iter().enumerate() {
        let slot = mount_offset + (index as u32) * 2;
        mounts.insert(
            id.index(),
            MountPoint {
                start: nodes.get(slot).unchecked_into(),
                end: nodes.get(slot + 1).unchecked_into(),
            },
        );
    }
    Ok(TemplateNodes {
        binding_bundle: None,
        elements,
        texts,
        mounts,
    })
}

#[inline(never)]
fn apply_bundle_text_value(nodes: &JsValue, index: u32, value: crate::dom::text_value::Output) {
    match value {
        crate::dom::text_value::Output::String(value) => binding_text(nodes, index, &value),
        crate::dom::text_value::Output::Integer(value) => binding_integer_text(nodes, index, value),
    }
}

#[inline(never)]
fn apply_bundle_attr_value(
    nodes: &JsValue,
    index: u32,
    name: &JsValue,
    value: Option<crate::dom::text_value::Output>,
) -> Result<(), JsValue> {
    match value {
        Some(crate::dom::text_value::Output::String(value)) => {
            binding_set_attribute(nodes, index, name, &value)
        }
        Some(crate::dom::text_value::Output::Integer(value)) => {
            binding_set_integer_attribute(nodes, index, name, value)
        }
        None => binding_remove_attribute(nodes, index, name),
    }
}

impl Scope {
    #[doc(hidden)]
    pub fn bundle_text_node_value(
        &mut self,
        nodes: &Rc<JsValue>,
        index: u32,
        read: impl Fn() -> crate::dom::text_value::Output + 'static,
    ) -> Result<(), JsValue> {
        self.bind_bundle_text_value(nodes, index, Box::new(read))
    }

    #[inline(never)]
    fn bind_bundle_text_value(
        &mut self,
        nodes: &Rc<JsValue>,
        index: u32,
        read: Box<dyn Fn() -> crate::dom::text_value::Output>,
    ) -> Result<(), JsValue> {
        let nodes = Rc::clone(nodes);
        let owner = self.owner();
        self.push_dom_effect(Box::new(move || {
            if !owner.is_disposed() {
                apply_bundle_text_value(&nodes, index, read());
            }
        }))
    }

    #[doc(hidden)]
    pub fn bundle_text_node_string(
        &mut self,
        nodes: &Rc<JsValue>,
        index: u32,
        read: impl Fn() -> String + 'static,
    ) -> Result<(), JsValue> {
        self.bind_bundle_text_string(nodes, index, Box::new(read))
    }

    #[inline(never)]
    fn bind_bundle_text_string(
        &mut self,
        nodes: &Rc<JsValue>,
        index: u32,
        read: Box<dyn Fn() -> String>,
    ) -> Result<(), JsValue> {
        let nodes = Rc::clone(nodes);
        let owner = self.owner();
        self.push_dom_effect(Box::new(move || {
            if !owner.is_disposed() {
                binding_text(&nodes, index, &read());
            }
        }))
    }

    #[doc(hidden)]
    pub fn bundle_attr(
        &mut self,
        nodes: &Rc<JsValue>,
        index: u32,
        name: &'static str,
        read: impl Fn() -> Option<String> + 'static,
    ) -> Result<(), JsValue> {
        self.bind_bundle_attr(nodes, index, name, Box::new(read))
    }

    #[inline(never)]
    fn bind_bundle_attr(
        &mut self,
        nodes: &Rc<JsValue>,
        index: u32,
        name: &'static str,
        read: Box<dyn Fn() -> Option<String>>,
    ) -> Result<(), JsValue> {
        let nodes = Rc::clone(nodes);
        let name = strings::static_attribute(name);
        self.bind_dom(move || match read() {
            Some(value) => binding_set_attribute(&nodes, index, &name, &value),
            None => binding_remove_attribute(&nodes, index, &name),
        })
    }

    /// A lone attribute interpolation, with the text path's conversion.
    /// `None` removes it.
    #[doc(hidden)]
    pub fn bundle_attr_value(
        &mut self,
        nodes: &Rc<JsValue>,
        index: u32,
        name: &'static str,
        read: impl Fn() -> Option<crate::dom::text_value::Output> + 'static,
    ) -> Result<(), JsValue> {
        self.bind_bundle_attr_value(nodes, index, name, Box::new(read))
    }

    #[inline(never)]
    fn bind_bundle_attr_value(
        &mut self,
        nodes: &Rc<JsValue>,
        index: u32,
        name: &'static str,
        read: Box<dyn Fn() -> Option<crate::dom::text_value::Output>>,
    ) -> Result<(), JsValue> {
        let nodes = Rc::clone(nodes);
        let name = strings::static_attribute(name);
        self.bind_dom(move || apply_bundle_attr_value(&nodes, index, &name, read()))
    }

    #[doc(hidden)]
    pub fn bundle_on(
        &mut self,
        nodes: &Rc<JsValue>,
        index: u32,
        event: &str,
        handler: impl FnMut(Event) + 'static,
    ) -> Result<(), JsValue> {
        self.on_bundle(nodes, index, event, handler)
    }
}
