// SPDX-License-Identifier: MIT
//! `window.external`: string messages to and from the app that embeds the runtime.

use std::sync::Arc;

use v8::{FunctionCallbackArguments, Local, Object, PinScope, ReturnValue};
use vellium_types::host::Embedder;

use super::{Inbox, Message, Native};
use crate::{
    bindings::{set, string},
    context_slots::ContextSlots,
};

pub(super) fn install(
    scope: &mut PinScope<'_, '_>,
    host: Local<'_, Object>,
    embedder: &dyn Embedder,
    inbox: Arc<Inbox>,
) -> Option<()> {
    let send = v8::Function::new(scope, send)?;
    set(scope, host, "externalSend", send.into())?;
    embedder.connect(Box::new(move |text| inbox.push(Message::External(text))));
    Some(())
}

fn send(scope: &mut PinScope<'_, '_>, args: FunctionCallbackArguments<'_>, _: ReturnValue) {
    let Some(text) = string(scope, args.get(0)) else {
        return;
    };
    if let Some(embedder) = scope
        .context_slot::<Native>()
        .and_then(|native| native.embedder.as_ref())
    {
        embedder.message(text);
    }
}
