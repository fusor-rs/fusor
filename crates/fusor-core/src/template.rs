//! The serialized HTML boundary. Compiler and runtime use these same types.
//!
//! Marker strings exist only at this boundary. Binding operations use typed IDs
//! during compilation and native DOM handles after a template has been resolved.

use std::{fmt, str::FromStr};

pub const VERSION: u32 = 4;
pub const FRAGMENT_START: &str = "fusor:fragment";
pub const FRAGMENT_END: &str = "/fusor:fragment";

/// Identity carried by a declared component's opening and closing range anchors.
pub fn fragment_marker(component: ComponentId, version: u32) -> String {
    format!("{FRAGMENT_START}:{version}:{component}")
}
pub const VERSION_ATTRIBUTE: &str = "data-fusor-version";
pub const COMPONENT_ATTRIBUTE: &str = "data-fusor-component";
pub const ELEMENT_ATTRIBUTE: &str = "data-fusor-node";
/// An element whose only child is a compiler-owned dynamic Text node.
pub const TEXT_ELEMENT_ATTRIBUTE: &str = "data-fusor-text";
/// Child regions controlled by components, lists, slots, or external widgets.
pub const MANAGED_ATTRIBUTE: &str = "data-fusor-managed";
/// A subtree whose contents belong to an external integration.
pub const EXTERNAL_ATTRIBUTE: &str = "data-fusor-external";
/// Runtime component roots, including clones of a declared HTML template.
pub const INSTANCE_ATTRIBUTE: &str = "data-fusor-instance";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidId;

impl fmt::Display for InvalidId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("expected a canonical unsigned template identifier")
    }
}

impl std::error::Error for InvalidId {}

/// Append a base-10 unsigned integer without pulling in `core::fmt`.
#[cfg(feature = "dom")]
#[inline(never)]
pub(crate) fn push_usize(output: &mut String, mut value: usize) {
    const DIGITS: [&str; 10] = ["0", "1", "2", "3", "4", "5", "6", "7", "8", "9"];
    let mut digits = [0u8; 20];
    let mut index = digits.len();
    loop {
        index -= 1;
        digits[index] = (value % 10) as u8;
        value /= 10;
        if value == 0 {
            break;
        }
    }
    for &digit in &digits[index..] {
        if let Some(&ch) = DIGITS.get(digit as usize) {
            output.push_str(ch);
        }
    }
}

fn parse_canonical_usize(value: &str) -> Result<usize, InvalidId> {
    if value.is_empty()
        || (value.len() > 1 && value.starts_with('0'))
        || !value.bytes().all(|byte| byte.is_ascii_digit())
    {
        return Err(InvalidId);
    }
    value.parse().map_err(|_| InvalidId)
}

macro_rules! identifier {
    ($name:ident) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
        pub struct $name(usize);

        impl $name {
            pub const fn new(index: usize) -> Self {
                Self(index)
            }

            pub const fn index(self) -> usize {
                self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.fmt(f)
            }
        }

        impl FromStr for $name {
            type Err = InvalidId;

            fn from_str(value: &str) -> Result<Self, Self::Err> {
                parse_canonical_usize(value).map(Self)
            }
        }
    };
}

/// A declared component's identity in the page. An application numbers its
/// components in library namespace 0. A component library numbers its own in
/// a nonzero namespace, so the templates of several crates share one document.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct ComponentId {
    library: u32,
    index: usize,
}

impl ComponentId {
    /// An application's component.
    pub const fn new(index: usize) -> Self {
        Self::in_library(0, index)
    }

    pub const fn in_library(library: u32, index: usize) -> Self {
        Self { library, index }
    }

    pub const fn library(self) -> u32 {
        self.library
    }

    /// The component's position among those its crate declares.
    pub const fn index(self) -> usize {
        self.index
    }

    /// The component `count` places after this one, in the same library.
    pub const fn offset(self, count: usize) -> Self {
        Self::in_library(self.library, self.index + count)
    }
}

/// `index` for an application's component, `library-index` for a library's.
impl fmt::Display for ComponentId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.library {
            0 => self.index.fmt(f),
            library => write!(f, "{library}-{}", self.index),
        }
    }
}

identifier!(ElementId);
identifier!(TextId);
identifier!(MountId);

/// A managed sibling region. Its component's nodes are inserted between
/// these comments, without introducing an HTML host element.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MountMarker {
    Start(MountId),
    End(MountId),
}

impl MountMarker {
    pub fn parse(value: &str) -> Result<Option<Self>, InvalidId> {
        if let Some(id) = value.strip_prefix("fusor:mount:") {
            id.parse().map(|id| Some(Self::Start(id)))
        } else if let Some(id) = value.strip_prefix("/fusor:mount:") {
            id.parse().map(|id| Some(Self::End(id)))
        } else {
            Ok(None)
        }
    }
}

impl fmt::Display for MountMarker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Start(id) => write!(f, "fusor:mount:{id}"),
            Self::End(id) => write!(f, "/fusor:mount:{id}"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextMarker {
    Start(TextId),
    End(TextId),
}

impl TextMarker {
    /// Ordinary HTML comments are not part of this protocol.
    pub fn parse(value: &str) -> Result<Option<Self>, InvalidId> {
        if let Some(id) = value.strip_prefix("fusor:") {
            id.parse().map(|id| Some(Self::Start(id)))
        } else if let Some(id) = value.strip_prefix("/fusor:") {
            id.parse().map(|id| Some(Self::End(id)))
        } else {
            Ok(None)
        }
    }
}

impl fmt::Display for TextMarker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Start(id) => write!(f, "fusor:{id}"),
            Self::End(id) => write!(f, "/fusor:{id}"),
        }
    }
}

/// Authors mark router links with this; every other `data-fusor-*` name belongs
/// to the compiler and runtime.
pub const LINK_ATTRIBUTE: &str = "data-fusor-link";

pub fn reserved_attribute(name: &str) -> bool {
    name.starts_with("data-fusor-") && name != LINK_ATTRIBUTE
}

pub fn reserved_comment(value: &str) -> bool {
    value.starts_with("fusor:") || value.starts_with("/fusor:")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RootKind {
    Existing,
    Template,
    /// A declared template whose native roots share an owned sibling range.
    Fragment,
}

/// How `bind` treats an `<input>` by its `type`. The compiler rejects the
/// kinds it cannot bind; the runtime checks that a mounted input still matches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputKind {
    /// Text-like, numeric, date and color inputs, whose `value` the user edits.
    Text,
    Checkbox,
    Radio,
    File,
    /// Hidden and button-like inputs, whose `value` the user cannot edit.
    Uneditable,
}

#[inline(never)]
fn eq_ascii(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

impl InputKind {
    pub fn of(kind: &str) -> Self {
        const KINDS: [(&str, InputKind); 8] = [
            ("checkbox", InputKind::Checkbox),
            ("radio", InputKind::Radio),
            ("file", InputKind::File),
            ("hidden", InputKind::Uneditable),
            ("button", InputKind::Uneditable),
            ("submit", InputKind::Uneditable),
            ("reset", InputKind::Uneditable),
            ("image", InputKind::Uneditable),
        ];
        for (name, matched) in KINDS {
            if eq_ascii(kind, name) {
                return matched;
            }
        }
        Self::Text
    }

    #[cfg(feature = "dom")]
    pub(crate) fn debug_name(self) -> &'static str {
        match self {
            Self::Text => "Text",
            Self::Checkbox => "Checkbox",
            Self::Radio => "Radio",
            Self::File => "File",
            Self::Uneditable => "Uneditable",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ElementDescriptor {
    pub id: ElementId,
    pub tag: &'static str,
    pub children: ChildPolicy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChildPolicy {
    Static,
    /// A list, component, slot, or attachment owns this element's child region.
    Managed,
}

/// A dynamic Text node occupying the complete contents of one native element.
#[derive(Debug, Clone, Copy)]
pub struct TextElementDescriptor {
    pub id: TextId,
    /// Present only when other bindings also need this element's handle.
    pub host: Option<ElementId>,
    pub tag: &'static str,
}

/// A compile-time description of every DOM handle a component needs.
/// The runtime validates the entire description before installing any behavior.
#[derive(Debug)]
pub struct TemplateDescriptor {
    pub version: u32,
    pub component: ComponentId,
    pub kind: RootKind,
    pub elements: &'static [ElementDescriptor],
    pub texts: &'static [TextId],
    /// Exact sole-child text bindings, associated with a validated native host.
    pub text_elements: &'static [TextElementDescriptor],
}

/// Shared HTML escaping for runtime values and compiler-folded literals.
pub fn escape_into(output: &mut String, value: &str, attribute: bool) {
    for ch in value.chars() {
        match ch {
            '&' => output.push_str("&amp;"),
            '<' => output.push_str("&lt;"),
            '>' => output.push_str("&gt;"),
            '"' if attribute => output.push_str("&quot;"),
            '\'' if attribute => output.push_str("&#39;"),
            ch => output.push(ch),
        }
    }
}
