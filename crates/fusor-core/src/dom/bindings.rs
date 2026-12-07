use super::{ElementTarget, InputTarget, JsValue, Listener, Scope, strings, text_value};
use crate::Effect;
use std::{cell::RefCell, rc::Rc};
use web_sys::{Element, Event, EventTarget, Text};

#[inline(never)]
fn apply_text_value(text: &Text, value: text_value::Output) {
    match value {
        text_value::Output::String(value) => strings::set_text_if_changed(text, &value),
        text_value::Output::Integer(value) => strings::set_integer_text_if_changed(text, value),
    }
}

#[inline(never)]
fn apply_attr(node: &Element, name: &str, value: Option<String>) -> Result<(), JsValue> {
    match value {
        Some(value) => node.set_attribute(name, &value),
        None => node.remove_attribute(name),
    }
}

#[inline(never)]
fn apply_attr_value(
    node: &Element,
    name: &str,
    value: Option<text_value::Output>,
) -> Result<(), JsValue> {
    match value {
        Some(text_value::Output::String(value)) => node.set_attribute(name, &value),
        Some(text_value::Output::Integer(value)) => {
            strings::set_integer_attribute(node, name, value)
        }
        None => node.remove_attribute(name),
    }
}

#[inline(never)]
fn apply_class(node: &Element, name: &str, active: bool) -> Result<(), JsValue> {
    node.class_list()
        .toggle_with_force(name, active)
        .map(|_| ())
}

impl Scope {
    pub(super) fn bind(
        &mut self,
        update: impl FnMut() -> Result<(), JsValue> + 'static,
    ) -> Result<(), JsValue> {
        self.bind_internal(Box::new(update), false)
    }

    /// Generated and standard-library DOM effects join attachment validation.
    /// Native descendants are validated before the first binding writes DOM.
    #[doc(hidden)]
    pub fn bind_dom(
        &mut self,
        update: impl FnMut() -> Result<(), JsValue> + 'static,
    ) -> Result<(), JsValue> {
        self.bind_internal(Box::new(update), self.is_hydrating())
    }

    #[inline(never)]
    fn bind_internal(
        &mut self,
        mut update: Box<dyn FnMut() -> Result<(), JsValue>>,
        deferred: bool,
    ) -> Result<(), JsValue> {
        let first_error = Rc::new(RefCell::new(None));
        let captured = first_error.clone();
        let mut first = true;
        let owner = self.owner();
        let callback = Box::new(move || {
            if owner.is_disposed() {
                return;
            }
            if let Err(error) = update() {
                if first {
                    *captured.borrow_mut() = Some(error);
                } else {
                    web_sys::console::error_1(&error);
                }
            }
            first = false;
        });
        let errors = first_error.clone();
        let binding = self.install_effect(
            deferred,
            callback,
            Box::new(move || errors.take().map_or(Ok(()), Err)),
        )?;
        if let Some(error) = first_error.take() {
            return Err(error);
        }
        self.push_effect(binding);
        Ok(())
    }

    #[inline(never)]
    pub(super) fn push_dom_effect(&mut self, callback: Box<dyn FnMut()>) -> Result<(), JsValue> {
        let binding = self.install_effect(self.is_hydrating(), callback, Box::new(|| Ok(())))?;
        self.push_effect(binding);
        Ok(())
    }

    /// Run `callback` now, or defer its first run to commit, which then
    /// reports `initialized`.
    fn install_effect(
        &mut self,
        deferred: bool,
        callback: Box<dyn FnMut()>,
        initialized: Box<dyn FnOnce() -> Result<(), JsValue>>,
    ) -> Result<Effect, JsValue> {
        #[cfg(not(feature = "islands"))]
        {
            let _ = (deferred, initialized);
            Ok(crate::reactive::effect_boxed(callback))
        }
        #[cfg(feature = "islands")]
        {
            if !deferred {
                return Ok(crate::reactive::effect_boxed(callback));
            }
            let binding = crate::reactive::prepared_effect_boxed(callback);
            let initialize = binding.initializer();
            self.before_commit(move || {
                initialize();
                initialized()
            })?;
            Ok(binding)
        }
    }

    /// Replace a text leaf's content reactively. Values are text, never HTML.
    pub fn text<T: ToString>(
        &mut self,
        target: impl ElementTarget,
        read: impl Fn() -> T + 'static,
    ) -> Result<(), JsValue> {
        let node = target.resolve(self)?;
        self.bind_dom(move || {
            let value = read().to_string();
            if node.text_content().as_deref() != Some(value.as_str()) {
                node.set_text_content(Some(&value));
            }
            Ok(())
        })
    }

    /// Bind a native text node, preserving its identity and all sibling nodes.
    pub fn text_node<T: ToString>(
        &mut self,
        text: &Text,
        read: impl Fn() -> T + 'static,
    ) -> Result<(), JsValue> {
        self.text_node_string(text, move || read().to_string())
    }

    #[doc(hidden)]
    pub fn text_node_string(
        &mut self,
        text: &Text,
        read: impl Fn() -> String + 'static,
    ) -> Result<(), JsValue> {
        self.bind_text_node_string(text, Box::new(read))
    }

    #[inline(never)]
    fn bind_text_node_string(
        &mut self,
        text: &Text,
        read: Box<dyn Fn() -> String>,
    ) -> Result<(), JsValue> {
        let text = text.clone();
        let owner = self.owner();
        self.push_dom_effect(Box::new(move || {
            if !owner.is_disposed() {
                strings::set_text_if_changed(&text, &read());
            }
        }))
    }

    #[doc(hidden)]
    pub fn text_node_value(
        &mut self,
        text: &Text,
        read: impl Fn() -> text_value::Output + 'static,
    ) -> Result<(), JsValue> {
        self.bind_text_node_value(text, Box::new(read))
    }

    #[inline(never)]
    fn bind_text_node_value(
        &mut self,
        text: &Text,
        read: Box<dyn Fn() -> text_value::Output>,
    ) -> Result<(), JsValue> {
        let text = text.clone();
        let owner = self.owner();
        self.push_dom_effect(Box::new(move || {
            if !owner.is_disposed() {
                apply_text_value(&text, read());
            }
        }))
    }

    /// Bind an attribute. `None` removes it, including boolean attributes.
    pub fn attr(
        &mut self,
        target: impl ElementTarget,
        name: &str,
        read: impl Fn() -> Option<String> + 'static,
    ) -> Result<(), JsValue> {
        let node = target.resolve(self)?;
        self.bind_attr(node, name.to_owned(), Box::new(read))
    }

    #[inline(never)]
    fn bind_attr(
        &mut self,
        node: Element,
        name: String,
        read: Box<dyn Fn() -> Option<String>>,
    ) -> Result<(), JsValue> {
        self.bind_dom(move || apply_attr(&node, &name, read()))
    }

    /// Compiler entry point for a lone attribute interpolation, with the text
    /// path's exact-integer conversion. `None` removes it.
    #[doc(hidden)]
    pub fn attr_value(
        &mut self,
        target: impl ElementTarget,
        name: &str,
        read: impl Fn() -> Option<text_value::Output> + 'static,
    ) -> Result<(), JsValue> {
        let node = target.resolve(self)?;
        self.bind_attr_value(node, name.to_owned(), Box::new(read))
    }

    #[inline(never)]
    fn bind_attr_value(
        &mut self,
        node: Element,
        name: String,
        read: Box<dyn Fn() -> Option<text_value::Output>>,
    ) -> Result<(), JsValue> {
        self.bind_dom(move || apply_attr_value(&node, &name, read()))
    }

    pub fn class(
        &mut self,
        target: impl ElementTarget,
        name: &str,
        read: impl Fn() -> bool + 'static,
    ) -> Result<(), JsValue> {
        let node = target.resolve(self)?;
        self.bind_class(node, name.to_owned(), Box::new(read))
    }

    #[inline(never)]
    fn bind_class(
        &mut self,
        node: Element,
        name: String,
        read: Box<dyn Fn() -> bool>,
    ) -> Result<(), JsValue> {
        self.bind_dom(move || apply_class(&node, &name, read()))
    }

    /// Listen to a DOM event. All signal writes in one handler are batched.
    pub fn on(
        &mut self,
        target: impl ElementTarget,
        event: &str,
        handler: impl FnMut(Event) + 'static,
    ) -> Result<(), JsValue> {
        let target: EventTarget = target.resolve(self)?.into();
        self.listen_node(target, event, Box::new(handler))
    }

    /// Hand the resolved element to `attach` once this scope is active, so the
    /// element is in the document and can be measured. Runs at most once.
    pub fn element(
        &mut self,
        target: impl ElementTarget,
        attach: impl FnOnce(Element) + 'static,
    ) -> Result<(), JsValue> {
        let element = target.resolve(self)?;
        let registration = self.owner().on_activate(move || attach(element));
        self.retain(registration);
        Ok(())
    }

    /// Listen on a validated binding bundle entry, without fetching its node.
    pub(super) fn on_bundle(
        &mut self,
        nodes: &Rc<JsValue>,
        index: u32,
        event: &str,
        handler: impl FnMut(Event) + 'static,
    ) -> Result<(), JsValue> {
        self.listen_bundle(Rc::clone(nodes), index, event, Box::new(handler))
    }

    #[inline(never)]
    fn listen_node(
        &mut self,
        target: EventTarget,
        event: &str,
        handler: Box<dyn FnMut(Event)>,
    ) -> Result<(), JsValue> {
        let owner = self.owner();
        let listener =
            Listener::batched_node(target, event, Box::new(move || owner.is_active()), handler)?;
        self.push_listener(listener);
        Ok(())
    }

    #[inline(never)]
    fn listen_bundle(
        &mut self,
        nodes: Rc<JsValue>,
        index: u32,
        event: &str,
        handler: Box<dyn FnMut(Event)>,
    ) -> Result<(), JsValue> {
        let owner = self.owner();
        let listener = Listener::batched_bundle(
            nodes,
            index,
            event,
            Box::new(move || owner.is_active()),
            handler,
        )?;
        self.push_listener(listener);
        Ok(())
    }

    pub fn checked(
        &mut self,
        target: impl InputTarget,
        read: impl Fn() -> bool + 'static,
    ) -> Result<(), JsValue> {
        let input = target.resolve_input(self)?;
        self.bind_dom(move || {
            input.set_checked(read());
            Ok(())
        })
    }

    /// Bind the current input property, including changes after user edits.
    pub fn value(
        &mut self,
        target: impl InputTarget,
        read: impl Fn() -> String + 'static,
    ) -> Result<(), JsValue> {
        let input = target.resolve_input(self)?;
        self.bind_dom(move || {
            let value = read();
            if input.value() != value {
                input.set_value(&value);
            }
            Ok(())
        })
    }
}
