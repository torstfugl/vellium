// SPDX-License-Identifier: MIT

use std::borrow::Cow;

use markup5ever::{LocalName, local_name, ns};
use stylo_dom::ElementState as Matched;
use vellium_types::{NodeId, journal::ElementState};

use crate::{Document, Element};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InputKind {
    Text,
    Search,
    Password,
    Email,
    Url,
    Tel,
    Number,
    Checkbox,
    Radio,
    Button,
    Submit,
    Reset,
    /// Of a date or time, with fields in a shadow tree of its own.
    Temporal,
    Color,
    File,
    Other,
}

impl Element {
    pub(crate) fn is_text_control(&self) -> bool {
        (self.namespace == ns!(html) && &*self.name == "textarea")
            || matches!(
                self.input_kind(),
                Some(
                    InputKind::Text
                        | InputKind::Search
                        | InputKind::Password
                        | InputKind::Email
                        | InputKind::Url
                        | InputKind::Tel
                        | InputKind::Number
                )
            )
    }

    /// The `type` attribute in lower case.
    fn type_name(&self) -> Option<Cow<'_, str>> {
        self.attr(&ns!(), &markup5ever::local_name!("type"))
            .map(|attr| {
                if attr.scalar.bytes().any(|byte| byte.is_ascii_uppercase()) {
                    Cow::Owned(attr.scalar.to_ascii_lowercase())
                } else {
                    Cow::Borrowed(attr.scalar.as_str())
                }
            })
    }

    /// What `:required`, `:valid` and their like match. The DOM only tells
    /// which controls are invalid or out of range, so that a control without a
    /// constraint costs it nothing.
    pub(crate) fn validation_state(&self, bits: u32, disabled: bool) -> Matched {
        use ElementState as S;
        let mut state = Matched::empty();
        let has = |name: LocalName| self.attr(&ns!(), &name).is_some();
        let name: &str = &self.name;
        let (validates, requires) = match name {
            "form" | "fieldset" => (true, None),
            "select" => (!disabled, Some(true)),
            "textarea" => (!disabled && !has(local_name!("readonly")), Some(true)),
            "button" => {
                let kind = self.type_name();
                let other = matches!(kind.as_deref(), Some("button" | "reset"));
                (!disabled && !other, Some(false))
            }
            "input" => {
                let kind = self.type_name();
                let kind = kind.as_deref().unwrap_or_default();
                let barred = matches!(kind, "hidden" | "button" | "reset" | "image");
                let optional = barred || matches!(kind, "color" | "range" | "submit");
                let validates = !disabled && !barred && !has(local_name!("readonly"));
                let ranged = matches!(
                    kind,
                    "number" | "range" | "date" | "month" | "week" | "time" | "datetime-local"
                );
                if validates && ranged {
                    let empty = || match &self.value {
                        Some(value) => value.is_empty(),
                        None => self
                            .attr(&ns!(), &local_name!("value"))
                            .is_none_or(|attr| attr.scalar.is_empty()),
                    };
                    if bits & S::OUT_OF_RANGE.bits() != 0 {
                        state.insert(Matched::OUTOFRANGE);
                    } else if kind == "range"
                        || has(local_name!("min"))
                        || has(local_name!("max"))
                        || empty()
                    {
                        state.insert(Matched::INRANGE);
                    }
                }
                (validates, Some(!optional))
            }
            // Chromium lets a disabled one match `:valid` as well. The DOM
            // tells of none that is both disabled and invalid.
            _ if self.is_form_associated() => (true, None),
            _ => return state,
        };
        if let Some(can_be_required) = requires {
            let required = can_be_required && has(local_name!("required"));
            state.insert(if required {
                Matched::REQUIRED
            } else {
                Matched::OPTIONAL_
            });
        }
        if validates {
            let invalid = bits & S::INVALID.bits() != 0;
            let touched = bits & S::TOUCHED.bits() != 0;
            state.insert(match invalid {
                true => Matched::INVALID,
                false => Matched::VALID,
            });
            if touched {
                state.insert(match invalid {
                    true => Matched::USER_INVALID,
                    false => Matched::USER_VALID,
                });
            }
        }
        state
    }

    pub(crate) fn input_kind(&self) -> Option<InputKind> {
        if self.namespace != ns!(html) || &*self.name != "input" {
            return None;
        }
        Some(match self.type_name().as_deref() {
            Some("search") => InputKind::Search,
            Some("password") => InputKind::Password,
            Some("email") => InputKind::Email,
            Some("url") => InputKind::Url,
            Some("tel") => InputKind::Tel,
            Some("number") => InputKind::Number,
            Some("checkbox") => InputKind::Checkbox,
            Some("radio") => InputKind::Radio,
            Some("button") => InputKind::Button,
            Some("submit") => InputKind::Submit,
            Some("reset") => InputKind::Reset,
            Some("date" | "datetime-local" | "month" | "time" | "week") => InputKind::Temporal,
            Some("color") => InputKind::Color,
            Some("file") => InputKind::File,
            Some("hidden" | "image" | "range") => InputKind::Other,
            _ => InputKind::Text,
        })
    }

    pub(crate) fn can_be_disabled(&self) -> bool {
        self.namespace == ns!(html)
            && matches!(
                &*self.name,
                "button" | "fieldset" | "input" | "optgroup" | "option" | "select" | "textarea"
            )
    }

    /// A custom element that takes part in forms. The DOM tells whether one
    /// is disabled, with what it inherits.
    pub(crate) fn is_form_associated(&self) -> bool {
        self.state & ElementState::FORM_ASSOCIATED.bits() != 0
    }

    /// A snapshot without a state write uses the packed HTML defaults.
    /// Once journaled, both true and false bits supersede those defaults.
    pub(crate) fn form_state(&self) -> u32 {
        use ElementState as S;
        let mut state = self.state;
        if self.namespace != ns!(html) {
            return state;
        }
        let name: &str = &self.name;
        if !self.can_be_disabled() {
            let controls = [S::CHECKED, S::SELECTED, S::DISABLED, S::READ_ONLY];
            if self.is_form_associated() {
                return state;
            }
            return controls
                .iter()
                .fold(state, |state, bit| state & !bit.bits());
        }
        let checkable = matches!(
            self.input_kind(),
            Some(InputKind::Checkbox | InputKind::Radio)
        );
        let mut default = |applicable: bool, bit: S, attr: &str| {
            if !applicable {
                state &= !bit.bits();
            } else if self.state_mask & bit.bits() == 0
                && self.attr(&ns!(), &LocalName::from(attr)).is_some()
            {
                state |= bit.bits();
            }
        };
        default(checkable, S::CHECKED, "checked");
        default(name == "option", S::SELECTED, "selected");
        default(true, S::DISABLED, "disabled");
        default(
            matches!(name, "input" | "textarea"),
            S::READ_ONLY,
            "readonly",
        );
        state
    }
}

/// The journaled editing operands. The displayed value is still SET_VALUE.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TextEdit {
    pub start: u32,
    pub end: u32,
    pub backward: bool,
    /// The focus shows at the end of the line it wraps from.
    pub upstream: bool,
    pub preedit: Box<[u16]>,
    pub cursor: u32,
}

impl Document {
    pub fn text_edit(&self, id: NodeId) -> Option<&TextEdit> {
        self.node(id)?.element()?.text_edit.as_deref()
    }

    pub fn is_text_control(&self, id: NodeId) -> bool {
        self.node(id)
            .and_then(|n| n.element())
            .is_some_and(Element::is_text_control)
    }

    pub fn input_kind(&self, id: NodeId) -> Option<InputKind> {
        self.node(id)?.element()?.input_kind()
    }

    /// An explicit empty value is distinct from a control with no SET_VALUE.
    pub fn live_value(&self, id: NodeId) -> Option<&[u16]> {
        self.node(id)?.element()?.value.as_deref()
    }

    /// The element's place in the top layer, if it is in it: later popovers
    /// have larger numbers and paint above earlier ones.
    pub fn top_layer_order(&self, id: NodeId) -> Option<u32> {
        self.node(id)?.element()?.top_layer
    }

    /// The anchor that an element has without a name: what opened the popover.
    pub fn implicit_anchor(&self, id: NodeId) -> Option<NodeId> {
        self.node(id)?.element()?.invoker
    }

    pub fn control_state(&self, id: NodeId) -> ElementState {
        let mut bits = self
            .node(id)
            .and_then(|node| node.element())
            .map_or(0, Element::form_state);
        if self.inherited_disabled(id) {
            bits |= ElementState::DISABLED.bits();
        }
        ElementState::from_bits(bits).expect("validated state")
    }

    pub(crate) fn inherited_disabled(&self, id: NodeId) -> bool {
        let disabled = |id| {
            self.node(id)
                .and_then(|node| node.element())
                .is_some_and(|element| element.form_state() & ElementState::DISABLED.bits() != 0)
        };
        match self.html_element(id) {
            Some("option") => {
                return self.parent(id).is_some_and(|parent| {
                    self.html_element(parent) == Some("optgroup") && disabled(parent)
                });
            }
            Some("button" | "fieldset" | "input" | "select" | "textarea") => {}
            _ => return false,
        }
        let mut child = id;
        while let Some(parent) = self.parent(child) {
            if self.html_element(parent) == Some("fieldset")
                && disabled(parent)
                && self.first_legend(parent) != Some(child)
            {
                return true;
            }
            child = parent;
        }
        false
    }

    pub(crate) fn first_legend(&self, fieldset: NodeId) -> Option<NodeId> {
        self.children(fieldset)?
            .iter()
            .copied()
            .find(|&child| self.html_element(child) == Some("legend"))
    }
}
