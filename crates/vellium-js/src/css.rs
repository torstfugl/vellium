// SPDX-License-Identifier: MIT

use v8::{Function, Local, Object, PinScope, Value};
use vellium_types::{NodeId, pack::ScriptKind};

use crate::{
    bindings::{array, set, two_byte, unsigned, utf16, with_bridge},
    bootstrap::PackedDocument,
    loader,
};

pub(crate) fn install(scope: &mut PinScope<'_, '_>, host: Local<'_, Object>) -> Option<()> {
    let parse = Function::new(scope, parse_rule)?;
    let specified = Function::new(scope, specified_value)?;
    set(scope, host, "cssSpecifiedValue", specified.into())?;
    let media = Function::new(scope, evaluate_media)?;
    set(scope, host, "cssParseRule", parse.into())?;
    let css_supports = Function::new(scope, supports)?;
    set(scope, host, "cssSupports", css_supports.into())?;
    let register = Function::new(scope, register_property)?;
    set(scope, host, "cssRegisterProperty", register.into())?;
    let imported = Function::new(scope, imported_rules)?;
    set(scope, host, "cssImportedRules", imported.into())?;
    let missing = Function::new(scope, missing_imports)?;
    set(scope, host, "cssMissingImports", missing.into())?;
    let add = Function::new(scope, add_import)?;
    set(scope, host, "cssAddImport", add.into())?;
    set(scope, host, "matchMedia", media.into())
}

fn imported_rules(
    scope: &mut PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut result: v8::ReturnValue,
) {
    let Some(url) = utf16(scope, args.get(0)) else {
        return;
    };
    let url = String::from_utf16_lossy(&url);
    let rules = with_bridge(scope, |bridge| bridge.engine.imported_rules(&url));
    match rules.and_then(|rules| strings(scope, rules)) {
        Some(rules) => result.set(rules.into()),
        None => result.set_null(),
    }
}

fn missing_imports(
    scope: &mut PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut result: v8::ReturnValue,
) {
    let Some(owner) = unsigned(args.get(0)).map(NodeId::from_raw) else {
        return;
    };
    let nested = args.get(1).is_true();
    let urls = with_bridge(scope, |bridge| bridge.engine.missing_imports(owner, nested));
    if let Some(urls) = strings(scope, urls) {
        result.set(urls.into());
    }
}

fn add_import(
    scope: &mut PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue,
) {
    let (Some(url), Some(css)) = (utf16(scope, args.get(0)), utf16(scope, args.get(1))) else {
        return;
    };
    let [url, css] = [url, css].map(|text| String::from_utf16_lossy(&text));
    with_bridge(scope, |bridge| bridge.engine.add_import(&url, css));
}

fn strings<'s>(scope: &mut PinScope<'s, '_>, list: Vec<String>) -> Option<Local<'s, v8::Array>> {
    array(scope, list, |scope, text| {
        Some(v8::String::new(scope, &text)?.into())
    })
}

fn supports(
    scope: &mut PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut result: v8::ReturnValue,
) {
    let Some(condition) = utf16(scope, args.get(0)) else {
        return;
    };
    let supported = with_bridge(scope, |bridge| bridge.engine.css_supports(&condition));
    result.set(v8::Boolean::new(scope, supported).into());
}

/// `(name, syntax, inherits, initialValue?)`. The answer is 0, or the number of
/// what is wrong with it.
fn register_property(
    scope: &mut PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    mut result: v8::ReturnValue,
) {
    let mut text = |index| Some(String::from_utf16_lossy(&utf16(scope, args.get(index))?));
    let (Some(name), Some(syntax)) = (text(0), text(1)) else {
        return;
    };
    let initial = args.get(3).is_string().then(|| text(3)).flatten();
    let registered = with_bridge(scope, |bridge| {
        let inherits = args.get(2).is_true();
        bridge
            .engine
            .register_property(&name, &syntax, inherits, initial.as_deref())
    });
    result.set_uint32(registered.map_or_else(|error| error as u32, |()| 0));
}

fn specified_value(
    scope: &mut PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments,
    mut result: v8::ReturnValue,
) {
    let (Some(name), Some(value)) = (utf16(scope, args.get(0)), utf16(scope, args.get(1))) else {
        return;
    };
    let parsed = with_bridge(scope, |bridge| {
        bridge.engine.specified_value(
            &String::from_utf16_lossy(&name),
            &String::from_utf16_lossy(&value),
        )
    });
    if let Some(value) = parsed.and_then(|s| v8::String::new(scope, &s)) {
        result.set(value.into());
    } else {
        result.set_null();
    }
}

fn parse_rule(
    scope: &mut PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments,
    mut result: v8::ReturnValue,
) {
    let Some(text) = utf16(scope, args.get(0)) else {
        return;
    };
    let rule = with_bridge(scope, |bridge| bridge.engine.parse_rule(&text));
    if let Some(rule) = rule {
        if let Some(text) = two_byte(scope, &rule) {
            result.set(text.into());
        }
    } else {
        result.set_null();
    }
}

fn evaluate_media(
    scope: &mut PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments,
    mut result: v8::ReturnValue,
) {
    let Some(query) = utf16(scope, args.get(0)) else {
        return;
    };
    let (media, matched) = with_bridge(scope, |bridge| bridge.engine.evaluate_media(&query));
    if let Some(media) = two_byte(scope, &media) {
        let object = Object::new(scope);
        let matched = v8::Boolean::new(scope, matched);
        if set(scope, object, "media", media.into()).is_some()
            && set(scope, object, "matches", matched.into()).is_some()
        {
            result.set(object.into());
        }
    }
}

pub(crate) fn packed_stylesheets<'s>(
    scope: &mut PinScope<'s, '_>,
    packed: &PackedDocument<'_>,
) -> Option<Local<'s, v8::Array>> {
    let links = packed
        .scripts()
        .filter(|(entry, _, _)| entry.kind == ScriptKind::ExternalStylesheet)
        .filter_map(|(entry, source, _)| {
            let path = String::from_utf16_lossy(&source.units().collect::<Vec<_>>());
            Some((entry.node_id, loader::stylesheet_url(scope, &path)?))
        })
        .collect::<Vec<_>>();
    array(scope, links, |scope, (node, url)| {
        let node = v8::Integer::new_from_unsigned(scope, node.raw());
        let url = v8::String::new(scope, &url)?;
        Some(v8::Array::new_with_elements(scope, &[node.into(), url.into()]).into())
    })
}

pub use vellium_types::engine::{AnimationEvent, AnimationEventType};

fn event_name(kind: AnimationEventType) -> &'static str {
    use AnimationEventType::*;
    match kind {
        TransitionRun => "transitionrun",
        TransitionStart => "transitionstart",
        TransitionEnd => "transitionend",
        TransitionCancel => "transitioncancel",
        AnimationStart => "animationstart",
        AnimationIteration => "animationiteration",
        AnimationEnd => "animationend",
        AnimationCancel => "animationcancel",
    }
}

pub(crate) fn animation<'s>(
    scope: &mut PinScope<'s, '_>,
    event: AnimationEvent,
) -> Option<Local<'s, Value>> {
    let object = Object::new(scope);
    let target = v8::Integer::new_from_unsigned(scope, event.target.raw());
    let kind = v8::String::new(scope, event_name(event.kind))?;
    let name = v8::String::new(scope, &event.name)?;
    let elapsed = v8::Number::new(scope, event.elapsed_time);
    let pseudo = match event.pseudo {
        Some(pseudo) => v8::String::new(scope, &pseudo)?.into(),
        None => v8::null(scope).into(),
    };
    set(scope, object, "target", target.into())?;
    set(scope, object, "pseudo", pseudo)?;
    set(scope, object, "type", kind.into())?;
    set(scope, object, "name", name.into())?;
    set(scope, object, "elapsedTime", elapsed.into())?;
    Some(object.into())
}
