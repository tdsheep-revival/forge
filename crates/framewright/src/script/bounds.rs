//! Recognizes the authored map bounds the root class's `frame1` records.
//!
//! A map root class extends `MapMc` and its `frame1` method assigns the four
//! inherited bound fields as literals. The recognizer reads exactly that
//! assignment shape over Ruffle's decoded AVM2 model and instruction stream, so
//! a script that merely contains the text `endX` — or assigns a computed value —
//! is not mistaken for the recorded bounds.

use std::collections::BTreeMap;

use swf::avm2::types::{AbcFile, ConstantPool, Index, Instance, Method, Op, Trait, TraitKind};

use super::{decode, decode_ops, local_name};
use crate::core::geometry::Rect;
use crate::core::ids::CharacterId;
use crate::source::{Document, Error};

/// Reads the authored map bounds from a map root class's first-frame script.
///
/// Only the root timeline's payloads are considered, because that is where an
/// AVM2 export's classes execute. Returns `Ok(None)` when the export has no name
/// or no matching `MapMc` subclass records bounds.
pub fn root_bounds(document: &Document, export: CharacterId) -> Result<Option<Rect>, Error> {
    let Some(name) = export_name(document, export) else {
        return Ok(None);
    };
    let Some(timeline) = document.timelines.get(&CharacterId::ROOT) else {
        return Ok(None);
    };
    for body in &timeline.abc {
        let abc = decode(body)?;
        for instance in &abc.instances {
            let class_name = local_name(&abc.constant_pool, instance.name);
            let super_name = local_name(&abc.constant_pool, instance.super_name);
            if class_name != name || super_name != "MapMc" {
                continue;
            }
            let method = frame1_method(&abc, instance).ok_or_else(|| missing_frame1(&name))?;
            let code = method_code(&abc, method).ok_or_else(|| missing_frame1(&name))?;
            let values = frame1_bounds(&abc.constant_pool, code)?;
            let end_x = finite_positive(values.get("endX").copied());
            let end_y = finite_positive(values.get("endY").copied());
            let (Some(end_x), Some(end_y)) = (end_x, end_y) else {
                return Err(invalid_bounds(&name));
            };
            if values.len() < 4 {
                return Err(invalid_bounds(&name));
            }
            return Ok(Some(Rect::new(0.0, 0.0, end_x as f32, end_y as f32)));
        }
    }
    Ok(None)
}

/// Returns the export name that names a character, in authored order.
fn export_name(document: &Document, export: CharacterId) -> Option<String> {
    document
        .exports
        .iter()
        .find(|(_, id)| **id == export)
        .map(|(name, _)| name.clone())
}

/// Returns the `frame1` method/getter/setter trait of an instance.
fn frame1_method(abc: &AbcFile, instance: &Instance) -> Option<Index<Method>> {
    instance.traits.iter().find_map(|trait_| {
        if local_name(&abc.constant_pool, trait_.name) != "frame1" {
            return None;
        }
        trait_method(trait_)
    })
}

/// Returns the method an accessor-like trait resolves to.
fn trait_method(trait_: &Trait) -> Option<Index<Method>> {
    match &trait_.kind {
        TraitKind::Method { method, .. }
        | TraitKind::Getter { method, .. }
        | TraitKind::Setter { method, .. } => Some(*method),
        _ => None,
    }
}

/// Resolves a method index to its body's code.
pub(crate) fn method_code(abc: &AbcFile, method: Index<Method>) -> Option<&[u8]> {
    let method = abc.methods.get(method.as_u30() as usize)?;
    let body = method.body?;
    abc.method_bodies
        .get(body.as_u30() as usize)
        .map(|body| body.code.as_slice())
}

/// Reads only the leading `this.<bound> = <literal>` assignments of `frame1`.
///
/// The prologue is skipped, then the recorded `(findproperty, push<literal>,
/// setproperty)` shape is consumed until the first instruction that does not
/// fit. Only the four bound names are kept.
fn frame1_bounds(pool: &ConstantPool, code: &[u8]) -> Result<BTreeMap<&'static str, f64>, Error> {
    let ops = decode_ops(code)?;
    let mut values = BTreeMap::new();
    let mut cursor = 0;
    while cursor < ops.len() && values.len() < 4 {
        match &ops[cursor] {
            Op::GetLocal { index: 0 } | Op::PushScope => {
                cursor += 1;
                continue;
            }
            _ => {}
        }
        let Some(Op::FindPropStrict { index } | Op::FindProperty { index }) = ops.get(cursor)
        else {
            break;
        };
        let property = local_name(pool, *index);
        let Some(push) = ops.get(cursor + 1) else {
            break;
        };
        let Some(value) = literal(pool, push) else {
            break;
        };
        let Some(Op::SetProperty { index } | Op::InitProperty { index }) = ops.get(cursor + 2)
        else {
            break;
        };
        if local_name(pool, *index) != property {
            break;
        }
        if let Some(key) = bound_name(&property) {
            values.insert(key, value);
        }
        cursor += 3;
    }
    Ok(values)
}

/// Returns the literal value a push instruction carries, when it carries one.
pub(crate) fn literal(pool: &ConstantPool, op: &Op) -> Option<f64> {
    match op {
        Op::PushByte { value } => Some(f64::from(*value as i8)),
        Op::PushShort { value } => Some(f64::from(*value)),
        Op::PushInt { value } => {
            let position = value.as_u30() as usize;
            if position == 0 {
                return None;
            }
            pool.ints.get(position - 1).map(|value| f64::from(*value))
        }
        Op::PushUint { value } => {
            let position = value.as_u30() as usize;
            if position == 0 {
                return None;
            }
            pool.uints.get(position - 1).map(|value| f64::from(*value))
        }
        Op::PushDouble { value } => {
            let position = value.as_u30() as usize;
            if position == 0 {
                return None;
            }
            pool.doubles.get(position - 1).copied()
        }
        _ => None,
    }
}

/// Returns the recorded bound name a property local name names, if any.
fn bound_name(name: &str) -> Option<&'static str> {
    match name {
        "startX" => Some("startX"),
        "startY" => Some("startY"),
        "endX" => Some("endX"),
        "endY" => Some("endY"),
        _ => None,
    }
}

/// Filters a bound value to a finite positive extent.
fn finite_positive(value: Option<f64>) -> Option<f64> {
    value.filter(|value| value.is_finite() && *value > 0.0)
}

/// The failure for a map class without a readable `frame1`.
fn missing_frame1(name: &str) -> Error {
    Error::malformed(format!("map root script {name}.frame1 is missing"), None)
}

/// The failure for a `frame1` that does not record positive literal bounds.
fn invalid_bounds(name: &str) -> Error {
    Error::malformed(
        format!("map root script {name}.frame1 must assign positive literal bounds to MapMc"),
        None,
    )
}
