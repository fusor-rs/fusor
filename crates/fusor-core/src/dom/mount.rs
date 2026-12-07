//! Validate the serialized template once and resolve native DOM handles.

use super::{JsValue, MountPoint, Scope, document};
use crate::OwnerHandle;
use crate::template::{
    self, ChildPolicy, ElementId, MountId, RootKind, TemplateDescriptor, TextId,
};
use std::{cell::Cell, rc::Rc};
use wasm_bindgen::JsCast;
use web_sys::{Element, HtmlInputElement, HtmlTemplateElement, Node, Text};

mod flat;

// Validated handles are unique by ID and moved out once by generated bindings.
struct Nodes<V>(Vec<(usize, Option<V>)>);
impl<V> Nodes<V> {
    fn new() -> Self {
        Self(Vec::new())
    }
    fn insert(&mut self, id: usize, value: V) {
        self.0.push((id, Some(value)));
    }
    fn take(&mut self, id: usize) -> Option<V> {
        self.0
            .iter_mut()
            .find(|(key, _)| *key == id)
            .and_then(|(_, value)| value.take())
    }
}
type Handles = Nodes<ElementHandle>;
type Mounts = Nodes<MountPoint>;
type Mounted = (Scope, TemplateNodes);

enum ElementHandle {
    Element(Element),
    Input(HtmlInputElement),
}

/// All handles have been checked against the compiler's template descriptor.
pub struct TemplateNodes {
    binding_bundle: Option<Rc<JsValue>>,
    elements: Handles,
    texts: Nodes<Text>,
    mounts: Mounts,
}

/// Deepest synchronous chain of generated component mounts.
const MAX_NESTING: usize = 128;

thread_local! {
    static NESTING: Cell<usize> = const { Cell::new(0) };
}

/// Held by a generated prepare while it mounts. Bounds recursive component
/// tags, including cycles across HTML modules.
///
/// ```compile_fail
/// let guard = fusor::dom::NestingGuard;
/// ```
#[doc(hidden)]
pub struct NestingGuard(());

impl NestingGuard {
    pub fn enter() -> Result<Self, JsValue> {
        let depth = NESTING.get();
        if depth >= MAX_NESTING {
            return Err(JsValue::from_str(
                "fusor: component nesting exceeds 128; check for recursive component tags",
            ));
        }
        NESTING.set(depth + 1);
        Ok(Self(()))
    }
}

impl Drop for NestingGuard {
    fn drop(&mut self) {
        NESTING.set(NESTING.get() - 1);
    }
}

#[cold]
#[inline(never)]
fn invalid(message: &str) -> JsValue {
    let mut text = String::with_capacity(26 + message.len());
    text.push_str("fusor: template mismatch: ");
    text.push_str(message);
    JsValue::from_str(&text)
}

#[cold]
#[inline(never)]
fn invalid_id(prefix: &str, id: usize) -> JsValue {
    let mut text = String::with_capacity(prefix.len() + 24);
    text.push_str(prefix);
    template::push_usize(&mut text, id);
    invalid(&text)
}

#[cold]
#[inline(never)]
fn invalid_id_suffix(prefix: &str, id: usize, suffix: &str) -> JsValue {
    let mut text = String::with_capacity(prefix.len() + suffix.len() + 24);
    text.push_str(prefix);
    template::push_usize(&mut text, id);
    text.push_str(suffix);
    invalid(&text)
}

impl TemplateNodes {
    fn bundle(binding_bundle: JsValue) -> Self {
        Self {
            binding_bundle: Some(Rc::new(binding_bundle)),
            elements: Handles::new(),
            texts: Nodes::new(),
            mounts: Mounts::new(),
        }
    }
}

/// Generated code moves each validated handle out exactly once.
#[doc(hidden)]
impl TemplateNodes {
    /// A generated flat component can retain native targets without unpacking
    /// every handle across the Wasm boundary.
    pub fn take_binding_bundle(&mut self) -> Option<Rc<JsValue>> {
        self.binding_bundle.take()
    }

    pub fn take_element(&mut self, id: ElementId) -> Result<Element, JsValue> {
        match self.elements.take(id.index()) {
            Some(ElementHandle::Element(element)) => Ok(element),
            Some(ElementHandle::Input(input)) => Ok(input.into()),
            None => Err(invalid_id("missing element ", id.index())),
        }
    }

    pub fn take_input(&mut self, id: ElementId) -> Result<HtmlInputElement, JsValue> {
        match self.elements.take(id.index()) {
            Some(ElementHandle::Input(input)) => Ok(input),
            _ => Err(invalid_id_suffix(
                "element ",
                id.index(),
                " is not an HTML input",
            )),
        }
    }

    pub fn take_text(&mut self, id: TextId) -> Result<Text, JsValue> {
        self.texts
            .take(id.index())
            .ok_or_else(|| invalid_id("missing text ", id.index()))
    }

    pub fn take_mount_point(&mut self, id: MountId) -> Result<MountPoint, JsValue> {
        self.mounts
            .take(id.index())
            .ok_or_else(|| invalid_id("missing component mount ", id.index()))
    }
}

#[derive(Clone, Copy)]
enum MountMode<'a> {
    Active,
    Prepared(Option<&'a OwnerHandle>),
    Bundled(Option<&'a OwnerHandle>),
}

impl MountMode<'_> {
    fn bundled(self) -> bool {
        matches!(self, Self::Bundled(_))
    }

    fn scope(self, root: Element) -> Scope {
        match self {
            Self::Active => Scope::new(root),
            Self::Prepared(parent) | Self::Bundled(parent) => Scope::new_prepared(root, parent),
        }
    }

    fn clone_template(self, template: &HtmlTemplateElement) -> Result<Scope, JsValue> {
        Ok(self.scope(Scope::clone_template_root(template)?))
    }
}

fn finish_preparation(
    mounted: Result<Mounted, JsValue>,
    parent: Option<&OwnerHandle>,
) -> Result<Mounted, JsValue> {
    let (mut scope, nodes) = mounted?;
    scope.finish_owner_preparation(parent);
    Ok((scope, nodes))
}

/// The first element of compiler-embedded HTML, parsed in a detached template.
fn parse_html(html: &str) -> Result<Option<Element>, JsValue> {
    let wrapper = document()?
        .create_element("template")?
        .dyn_into::<HtmlTemplateElement>()?;
    wrapper.set_inner_html(html);
    Ok(wrapper.content().first_element_child())
}

impl TemplateDescriptor {
    /// Fast path for components with no dynamic elements, text slots, or mount points.
    /// Enforces the exact same root identity, schema version, and unexpected-marker
    /// checks without pulling in template scanning, caching, or node maps.
    #[doc(hidden)]
    #[inline]
    pub fn prepare_static(
        &self,
        html: &'static str,
        parent: Option<&OwnerHandle>,
    ) -> Result<Scope, JsValue> {
        #[cfg(feature = "islands")]
        {
            if super::delivery::enabled() {
                return self
                    .prepare_with_points(html, &[], parent)
                    .map(|(scope, _)| scope);
            }
        }
        #[cfg(not(feature = "islands"))]
        let _ = html;
        let owner = parent.map(crate::Owner::child).unwrap_or_default();
        self.prepare_static_document(owner, parent)
    }

    #[inline(never)]
    fn prepare_static_document(
        &self,
        owner: crate::Owner,
        parent: Option<&OwnerHandle>,
    ) -> Result<Scope, JsValue> {
        let mut scope = {
            #[cfg(feature = "islands")]
            if let Some(root) = super::hydration::take_root()? {
                flat::hydrate_static(self, &root)?;
                let mut scope = Scope::with_owner(root, owner);
                scope.hydrating = true;
                scope
            } else {
                Scope::with_owner(flat::mount_static(self)?, owner)
            }
            #[cfg(not(feature = "islands"))]
            {
                Scope::with_owner(flat::mount_static(self)?, owner)
            }
        };
        scope.finish_owner_preparation(parent);
        Ok(scope)
    }

    /// Compiler entry point: retain the final prepared owner and readiness token.
    /// Integration setup still follows successful native descriptor validation.
    #[doc(hidden)]
    #[inline]
    pub fn prepare_with_points(
        &self,
        html: &'static str,
        mounts: &'static [MountId],
        parent: Option<&OwnerHandle>,
    ) -> Result<Mounted, JsValue> {
        #[cfg(feature = "islands")]
        let mounted = if super::delivery::enabled() {
            self.mount_embedded_root(html, mounts, MountMode::Prepared(parent))
        } else {
            self.mount_document_typed(mounts, MountMode::Prepared(parent))
        };
        #[cfg(not(feature = "islands"))]
        let mounted = {
            let _ = html;
            self.mount_document_typed(mounts, MountMode::Prepared(parent))
        };
        finish_preparation(mounted, parent)
    }

    /// Generated ordinary flat bindings retain the validated native bundle.
    /// Coherent preparation keeps the existing typed patch targets.
    #[doc(hidden)]
    #[inline]
    pub fn prepare_with_binding_bundle(
        &self,
        html: &'static str,
        parent: Option<&OwnerHandle>,
    ) -> Result<Mounted, JsValue> {
        if super::coherent::parent_is_coherent(parent) {
            return self.prepare_with_points(html, &[], parent);
        }
        #[cfg(feature = "islands")]
        let mounted = if super::delivery::enabled() {
            self.mount_embedded_root(html, &[], MountMode::Bundled(parent))
        } else {
            self.mount_document_bundled(MountMode::Bundled(parent))
        };
        #[cfg(not(feature = "islands"))]
        let mounted = {
            let _ = html;
            self.mount_document_bundled(MountMode::Bundled(parent))
        };
        finish_preparation(mounted, parent)
    }

    /// Compiler entry point for a template library without its own browser document.
    /// Package-local component IDs are not looked up in the consuming document.
    #[doc(hidden)]
    pub fn prepare_embedded(
        &self,
        html: &'static str,
        mounts: &'static [MountId],
        parent: Option<&OwnerHandle>,
        bundled: bool,
    ) -> Result<Mounted, JsValue> {
        let mode = if bundled && !super::coherent::parent_is_coherent(parent) {
            MountMode::Bundled(parent)
        } else {
            MountMode::Prepared(parent)
        };
        finish_preparation(self.mount_embedded_root(html, mounts, mode), parent)
    }

    /// Resolve a wrapper-free child group, adopting an existing native range
    /// during hydration without moving or replacing its nodes.
    #[doc(hidden)]
    pub fn prepare_fragment(
        &self,
        html: &'static str,
        mounts: &'static [MountId],
        parent: Option<&OwnerHandle>,
    ) -> Result<Mounted, JsValue> {
        let mounted = self.mount_fragment(html, mounts, MountMode::Prepared(parent));
        finish_preparation(mounted, parent)
    }

    pub fn mount(&self) -> Result<Mounted, JsValue> {
        self.mount_document_typed(&[], MountMode::Active)
    }

    fn mount_document_typed(
        &self,
        mounts: &'static [MountId],
        mode: MountMode<'_>,
    ) -> Result<Mounted, JsValue> {
        if let Some(root) = super::hydration::take_root()? {
            return self.hydrate_typed(root, mounts, mode);
        }
        let scope = self.find_document_root(mode)?;
        self.resolve_typed(scope, mounts)
    }

    fn mount_document_bundled(&self, mode: MountMode<'_>) -> Result<Mounted, JsValue> {
        if let Some(root) = super::hydration::take_root()? {
            if self.is_flat() {
                let binding_bundle = flat::hydrate_root(self, &root)?;
                let mut scope = mode.scope(root);
                scope.hydrating = true;
                return Ok((scope, TemplateNodes::bundle(binding_bundle)));
            }
            return self.hydrate_typed(root, &[], mode);
        }
        if self.kind == RootKind::Template && self.is_flat() {
            let (root, binding_bundle) = flat::mount_document_template(self)?;
            return Ok((mode.scope(root), TemplateNodes::bundle(binding_bundle)));
        }
        let scope = self.find_document_root(mode)?;
        self.resolve_bundled(scope)
    }

    fn mount_embedded_root(
        &self,
        html: &'static str,
        mounts: &'static [MountId],
        mode: MountMode<'_>,
    ) -> Result<Mounted, JsValue> {
        if let Some(root) = super::hydration::take_root()? {
            if mode.bundled() && mounts.is_empty() && self.is_flat() {
                let binding_bundle = flat::hydrate_root(self, &root)?;
                let mut scope = mode.scope(root);
                scope.hydrating = true;
                return Ok((scope, TemplateNodes::bundle(binding_bundle)));
            }
            return self.hydrate_typed(root, mounts, mode);
        }
        let root = parse_html(html)?.ok_or_else(|| invalid("empty embedded template"))?;
        let scope = match self.kind {
            RootKind::Template => mode.clone_template(
                &root
                    .dyn_into::<HtmlTemplateElement>()
                    .map_err(|_| invalid("expected embedded HTML template"))?,
            )?,
            RootKind::Existing => mode.scope(root),
            RootKind::Fragment => {
                return Err(invalid("fragment templates require range mounting"));
            }
        };
        if mode.bundled() && mounts.is_empty() && self.is_flat() {
            self.resolve_bundled(scope)
        } else {
            self.resolve_typed(scope, mounts)
        }
    }

    fn hydrate_typed(
        &self,
        root: Element,
        mounts: &'static [MountId],
        mode: MountMode<'_>,
    ) -> Result<Mounted, JsValue> {
        flat::check_server_identity(self, &root)?;
        let mut scope = mode.scope(root);
        scope.hydrating = true;
        self.resolve_typed(scope, mounts)
    }

    fn mount_fragment(
        &self,
        html: &'static str,
        mounts: &'static [MountId],
        mode: MountMode<'_>,
    ) -> Result<Mounted, JsValue> {
        let document = document()?;
        let marker = if self.kind == RootKind::Fragment {
            template::fragment_marker(self.component, self.version)
        } else {
            template::FRAGMENT_START.to_owned()
        };
        let mut end_marker = String::with_capacity(marker.len() + 1);
        end_marker.push('/');
        end_marker.push_str(&marker);
        if let Some(fragment) = super::hydration::take_range()? {
            if fragment.start.node_value().as_deref() != Some(&marker)
                || fragment.end.node_value().as_deref() != Some(&end_marker)
            {
                return Err(invalid("server fragment identity/shape mismatch"));
            }
            fragment.validate()?;
            let mut scope = mode.scope(document.create_element("div")?);
            scope.set_fragment(fragment);
            scope.hydrating = true;
            return self.resolve_typed(scope, mounts);
        }
        let template = parse_html(html)?
            .ok_or_else(|| invalid("missing children template"))?
            .dyn_into::<HtmlTemplateElement>()
            .map_err(|_| invalid("expected a children template"))?;
        let root = document.create_element("div")?;
        root.append_child(&template.content().clone_node_with_deep(true)?)?;
        let (mut scope, nodes) = self.resolve_typed(mode.scope(root), mounts)?;
        let start: Node = document.create_comment(&marker).into();
        let end: Node = document.create_comment(&end_marker).into();
        scope
            .root
            .insert_before(&start, scope.root.first_child().as_ref())?;
        scope.root.append_child(&end)?;
        scope.set_fragment(MountPoint { start, end });
        Ok((scope, nodes))
    }

    /// No managed child regions or form controls: a native bundle binds it.
    fn is_flat(&self) -> bool {
        for element in self.elements {
            if element.children != ChildPolicy::Static || is_form_tag(element.tag) {
                return false;
            }
        }
        for element in self.text_elements {
            if is_form_tag(element.tag) {
                return false;
            }
        }
        true
    }

    fn find_document_root(&self, mode: MountMode<'_>) -> Result<Scope, JsValue> {
        Ok(mode.scope(flat::find_document_root(self)?))
    }

    fn resolve_bundled(&self, scope: Scope) -> Result<Mounted, JsValue> {
        if !self.is_flat() {
            return self.resolve_typed(scope, &[]);
        }
        let cached = self.kind == RootKind::Template && !scope.is_hydrating();
        let binding_bundle = flat::resolve_bundle(self, &scope.root, cached)?;
        Ok((scope, TemplateNodes::bundle(binding_bundle)))
    }

    fn resolve_typed(
        &self,
        scope: Scope,
        expected_mounts: &'static [MountId],
    ) -> Result<Mounted, JsValue> {
        let cached =
            self.kind == RootKind::Template && !scope.is_hydrating() && scope.fragment().is_none();
        let nodes = flat::resolve_typed(self, expected_mounts, &scope, cached)?;
        Ok((scope, nodes))
    }
}

#[inline(never)]
fn is_form_tag(tag: &str) -> bool {
    matches!(tag, "input" | "textarea" | "select")
}
