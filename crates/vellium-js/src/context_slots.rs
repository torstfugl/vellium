// SPDX-License-Identifier: MIT

//! Binding state belongs to the executing V8 context. Borrow it through the
//! scope so Rust prevents calling back into JS while a mutable borrow is live.

use std::{
    any::{Any, TypeId},
    collections::HashMap,
    ops::{Deref, DerefMut},
    rc::Rc,
};

use v8::PinScope;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) struct ContextKey(u64);

impl ContextKey {
    pub(crate) fn generation(self) -> u64 {
        self.0
    }

    pub(crate) fn current(scope: &PinScope<'_, '_>) -> Option<Self> {
        scope
            .get_current_context()
            .get_slot::<Self>()
            .map(|key| *key)
    }
}

type Slots = HashMap<TypeId, Box<dyn Any>>;

#[derive(Default)]
struct Contexts {
    next: u64,
    slots: HashMap<u64, Slots>,
    /// The contexts that have a key.
    keyed: HashMap<u64, v8::Global<v8::Context>>,
}

/// An isolate that takes the keys from its contexts before it ends. The `v8`
/// crate has a weak handle for each context with one. It frees what that points
/// to first and ends V8 after that, and V8 still calls the handle if a
/// collection was under way.
pub(crate) struct KeyedIsolate(v8::OwnedIsolate);

impl KeyedIsolate {
    pub fn new(isolate: v8::OwnedIsolate) -> Self {
        Self(isolate)
    }
}

impl Deref for KeyedIsolate {
    type Target = v8::OwnedIsolate;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl DerefMut for KeyedIsolate {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl Drop for KeyedIsolate {
    fn drop(&mut self) {
        let Some(contexts) = self.0.get_slot_mut::<Contexts>() else {
            return;
        };
        let keyed = std::mem::take(&mut contexts.keyed);
        v8::scope!(let scope, &mut self.0);
        for context in keyed.values() {
            v8::Local::new(scope, context).clear_all_slots();
        }
    }
}

pub(crate) trait ContextSlots {
    fn context_slot<T: 'static>(&self) -> Option<&T>;
    fn context_slot_mut<T: 'static>(&mut self) -> Option<&mut T>;
    fn set_context_slot<T: 'static>(&mut self, value: T);
    fn remove_context_slot<T: 'static>(&mut self) -> Option<T>;
    fn clear_context_slots(&mut self);
}

impl ContextSlots for PinScope<'_, '_> {
    fn context_slot<T: 'static>(&self) -> Option<&T> {
        let key = self.get_current_context().get_slot::<ContextKey>()?;
        self.get_slot::<Contexts>()?
            .slots
            .get(&key.0)?
            .get(&TypeId::of::<T>())?
            .downcast_ref()
    }

    fn context_slot_mut<T: 'static>(&mut self) -> Option<&mut T> {
        let key = self.get_current_context().get_slot::<ContextKey>()?;
        self.get_slot_mut::<Contexts>()?
            .slots
            .get_mut(&key.0)?
            .get_mut(&TypeId::of::<T>())?
            .downcast_mut()
    }

    fn set_context_slot<T: 'static>(&mut self, value: T) {
        let context = self.get_current_context();
        let handle = v8::Global::new(self, context);
        if self.get_slot::<Contexts>().is_none() {
            self.set_slot(Contexts::default());
        }
        let contexts = self.get_slot_mut::<Contexts>().unwrap();
        let key = context.get_slot::<ContextKey>().unwrap_or_else(|| {
            let key = Rc::new(ContextKey(contexts.next));
            contexts.next = contexts
                .next
                .checked_add(1)
                .expect("context ID space exhausted");
            context.set_slot(key.clone());
            contexts.keyed.insert(key.0, handle);
            key
        });
        contexts
            .slots
            .entry(key.0)
            .or_default()
            .insert(TypeId::of::<T>(), Box::new(value));
    }

    fn remove_context_slot<T: 'static>(&mut self) -> Option<T> {
        let key = self.get_current_context().get_slot::<ContextKey>()?;
        let slots = self.get_slot_mut::<Contexts>()?.slots.get_mut(&key.0)?;
        Some(*slots.remove(&TypeId::of::<T>())?.downcast().ok()?)
    }

    fn clear_context_slots(&mut self) {
        crate::bindings::release_external_memory(self);
        let context = self.get_current_context();
        if let Some(key) = context.get_slot::<ContextKey>() {
            context.clear_all_slots();
            let contexts = self.get_slot_mut::<Contexts>().unwrap();
            contexts.keyed.remove(&key.0);
            contexts.slots.remove(&key.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Writes over memory that was freed just before it goes.
    struct Overwrites;

    impl Drop for Overwrites {
        fn drop(&mut self) {
            for size in [2, 3, 4, 5, 6] {
                std::mem::forget(vec![usize::MAX; size]);
            }
        }
    }

    #[test]
    fn an_isolate_can_end_while_a_collection_is_under_way() {
        crate::initialize_test_v8();
        for round in 1..=20 {
            let mut isolate = KeyedIsolate::new(v8::Isolate::new(Default::default()));
            for _ in 0..20 {
                v8::scope!(let scope, &mut *isolate);
                let context = v8::Context::new(scope, Default::default());
                let scope = &mut v8::ContextScope::new(scope, context);
                scope.set_context_slot(0_u32);
                context.set_slot(Rc::new(Overwrites));
            }
            v8::scope!(let scope, &mut *isolate);
            // Some of these sizes end while V8 marks.
            let context = v8::Context::new(scope, Default::default());
            let scope = &mut v8::ContextScope::new(scope, context);
            let source = format!(
                "const held = []; for (let i = 0; i < {}; i++) held.push(new Array(1000).fill(i))",
                round * 500
            );
            let source = v8::String::new(scope, &source).unwrap();
            let script = v8::Script::compile(scope, source, None).unwrap();
            script.run(scope).unwrap();
        }
    }
}
