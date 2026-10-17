//! Recognizes Animate's generated terminal walk-loop control frame script.
//!
//! Adobe Animate registers a generated frame script with `addFrameScript(index,
//! method)`, where the method's body is either `gotoAndPlay(0)` back to the
//! walk loop's first frame or a bare `stop()`. The recognizer resolves the
//! registered index and method through the decoded AVM2 tables and instruction
//! stream, so an unrelated `frame<N>` method that nothing registers, or a
//! registration for a different frame, is never mistaken for the control.

use swf::avm2::types::{AbcFile, Index, Method, Op, Trait, TraitKind};

use super::bounds::{literal, method_code};
use super::{decode, decode_ops, local_name};
use crate::core::ids::{CharacterId, FrameIndex};
use crate::source::{Document, Error, Timeline};

/// Whether a clip ends its walk with Animate's generated terminal control frame.
///
/// `terminal_frame` is the walk action's exclusive end — the frame after its
/// last authored pose, which is also the one-based number Animate names the
/// generated method with. `loop_frame` and `loop_label` name the pose the
/// control jumps back to, so the caller states which loop it expects and a
/// script that jumps anywhere else is not this control.
///
/// The clip's own timeline payloads and the root timeline's payloads are
/// considered, because Animate emits the registration from the exported class's
/// initializer.
pub fn terminal_walk_control(
    document: &Document,
    clip: CharacterId,
    terminal_frame: FrameIndex,
    loop_frame: FrameIndex,
    loop_label: &str,
) -> Result<bool, Error> {
    let mut timelines: Vec<&Timeline> = Vec::new();
    if let Some(timeline) = document.timelines.get(&clip) {
        timelines.push(timeline);
    }
    if clip != CharacterId::ROOT
        && let Some(timeline) = document.timelines.get(&CharacterId::ROOT)
    {
        timelines.push(timeline);
    }
    let target = terminal_frame.get();
    for timeline in timelines {
        for body in &timeline.abc {
            let abc = decode(body)?;
            if registers_control(
                &abc,
                target,
                Loop {
                    frame: u64::from(loop_frame.get()),
                    label: loop_label,
                },
            )? {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// Where a looping clip jumps back to.
#[derive(Clone, Copy)]
struct Loop<'a> {
    /// Frame the loop restarts at.
    frame: u64,
    /// Label of that frame.
    label: &'a str,
}

/// Whether any method body registers the terminal control frame script.
fn registers_control(abc: &AbcFile, target: u32, target_loop: Loop<'_>) -> Result<bool, Error> {
    for body in &abc.method_bodies {
        let ops = decode_ops(&body.code)?;
        if registers_in(abc, &ops, target, target_loop)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether one method body's instructions register the control frame script.
fn registers_in(
    abc: &AbcFile,
    ops: &[Op],
    target: u32,
    target_loop: Loop<'_>,
) -> Result<bool, Error> {
    for (cursor, op) in ops.iter().enumerate() {
        let Some((name, num_args)) = call_name(abc, op) else {
            continue;
        };
        if name != "addFrameScript" || num_args == 0 || num_args % 2 != 0 {
            continue;
        }
        let Some(args) = collect_args(abc, ops, cursor, num_args as usize) else {
            continue;
        };
        let expected_name = format!("frame{target}");
        for [index, method] in args.as_chunks::<2>().0 {
            // A frame script index is zero-based, so the terminal frame `target`
            // is registered as `target - 1`, and Animate names its method after
            // the one-based frame. Both have to agree: a script registered for
            // another frame, or a method with the right name that nothing
            // registers, is not this control.
            let Arg::Int(index) = index else {
                continue;
            };
            if *index != i64::from(target) - 1 {
                continue;
            }
            let Some(method) = resolve_method(abc, method) else {
                continue;
            };
            if !resolves_to_name(abc, method, &expected_name) {
                continue;
            }
            let Some(code) = method_code(abc, method) else {
                continue;
            };
            if is_loop_control(abc, code, target_loop)? {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// A stacked argument of an `addFrameScript` call.
enum Arg {
    /// A constant integer literal.
    Int(i64),
    /// A method reference by index.
    Method(Index<Method>),
    /// A method reference by name.
    Named(String),
}

/// Returns the property local name and argument count of a call operation.
fn call_name(abc: &AbcFile, op: &Op) -> Option<(String, u32)> {
    let (index, num_args) = match op {
        Op::CallProperty { index, num_args }
        | Op::CallPropVoid { index, num_args }
        | Op::CallPropLex { index, num_args } => (*index, *num_args),
        _ => return None,
    };
    Some((local_name(&abc.constant_pool, index), num_args))
}

/// Collects the stacked arguments that precede a call, right to left.
fn collect_args(abc: &AbcFile, ops: &[Op], call: usize, count: usize) -> Option<Vec<Arg>> {
    let mut args = Vec::with_capacity(count);
    let mut cursor = call;
    for _ in 0..count {
        cursor = cursor.checked_sub(1)?;
        match &ops[cursor] {
            Op::PushByte { value } => args.push(Arg::Int(i64::from(*value as i8))),
            Op::PushShort { value } => args.push(Arg::Int(i64::from(*value))),
            Op::PushInt { value } => args.push(pool_int(abc, *value)?),
            Op::PushUint { value } => args.push(pool_uint(abc, *value)?),
            Op::NewFunction { index } => args.push(Arg::Method(*index)),
            Op::GetLex { index } => args.push(Arg::Named(local_name(&abc.constant_pool, *index))),
            Op::GetProperty { index } => {
                cursor = cursor.checked_sub(1)?;
                if !matches!(ops[cursor], Op::GetLocal { index: 0 }) {
                    return None;
                }
                args.push(Arg::Named(local_name(&abc.constant_pool, *index)));
            }
            _ => return None,
        }
    }
    args.reverse();
    Some(args)
}

/// Returns the integer pool argument a `pushint` carries.
fn pool_int(abc: &AbcFile, index: Index<i32>) -> Option<Arg> {
    let position = index.as_u30() as usize;
    if position == 0 {
        return None;
    }
    abc.constant_pool
        .ints
        .get(position - 1)
        .map(|value| Arg::Int(i64::from(*value)))
}

/// Returns the unsigned pool argument a `pushuint` carries.
fn pool_uint(abc: &AbcFile, index: Index<u32>) -> Option<Arg> {
    let position = index.as_u30() as usize;
    if position == 0 {
        return None;
    }
    abc.constant_pool
        .uints
        .get(position - 1)
        .map(|value| Arg::Int(i64::from(*value)))
}

/// Resolves an argument to the method body it names.
fn resolve_method(abc: &AbcFile, arg: &Arg) -> Option<Index<Method>> {
    match arg {
        Arg::Method(index) => Some(*index),
        Arg::Named(name) => named_method(abc, name),
        Arg::Int(_) => None,
    }
}

/// Whether a method index is registered under the expected trait name.
///
/// An inline function has no trait name of its own, so it can only be checked
/// through the trait that declared it; a named argument is resolved to the trait
/// method of that name, which makes the check the name itself.
fn resolves_to_name(abc: &AbcFile, method: Index<Method>, expected: &str) -> bool {
    let named = |traits: &[Trait]| -> bool {
        traits.iter().any(|trait_| {
            local_name(&abc.constant_pool, trait_.name) == expected
                && matches!(
                    &trait_.kind,
                    TraitKind::Method { method: declared, .. }
                    | TraitKind::Getter { method: declared, .. }
                    | TraitKind::Setter { method: declared, .. }
                        if *declared == method
                )
        })
    };
    abc.instances.iter().any(|instance| named(&instance.traits))
        || abc.classes.iter().any(|class| named(&class.traits))
        || abc.scripts.iter().any(|script| named(&script.traits))
}

/// Resolves a method name to the trait method it names.
fn named_method(abc: &AbcFile, name: &str) -> Option<Index<Method>> {
    let from = |traits: &[Trait]| -> Option<Index<Method>> {
        traits.iter().find_map(|trait_| {
            if local_name(&abc.constant_pool, trait_.name) != name {
                return None;
            }
            match &trait_.kind {
                TraitKind::Method { method, .. }
                | TraitKind::Getter { method, .. }
                | TraitKind::Setter { method, .. } => Some(*method),
                _ => None,
            }
        })
    };
    abc.instances
        .iter()
        .find_map(|instance| from(&instance.traits))
        .or_else(|| abc.classes.iter().find_map(|class| from(&class.traits)))
        .or_else(|| abc.scripts.iter().find_map(|script| from(&script.traits)))
}

/// Whether a method body is the generated loop control.
fn is_loop_control(abc: &AbcFile, code: &[u8], target_loop: Loop<'_>) -> Result<bool, Error> {
    let ops = decode_ops(code)?;
    for (cursor, op) in ops.iter().enumerate() {
        let Some((name, num_args)) = call_name(abc, op) else {
            continue;
        };
        let goto = match (name.as_str(), num_args) {
            ("stop", 0) => false,
            ("gotoAndPlay", 1) => true,
            _ => continue,
        };
        if !matches!(ops.get(cursor + 1), Some(Op::ReturnVoid)) {
            continue;
        }
        let mut prefix: Vec<&Op> = ops[..cursor].iter().collect();
        if goto {
            let Some(push) = prefix.pop() else {
                continue;
            };
            // Animate emits either the loop's frame number or the loop's frame
            // label; both name the same authored pose, so both are accepted and
            // anything else is some other jump.
            let matches = match push {
                Op::PushString { value } => abc
                    .constant_pool
                    .strings
                    .get(value.as_u30() as usize - 1)
                    .is_some_and(|name| name == target_loop.label.as_bytes()),
                _ => literal(&abc.constant_pool, push) == Some(target_loop.frame as f64),
            };
            if !matches {
                continue;
            }
        }
        if prefix.iter().all(|op| is_prologue_or_lookup(op)) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether an operation belongs to a frame script method's prologue or a
/// scope/property lookup.
fn is_prologue_or_lookup(op: &Op) -> bool {
    matches!(
        op,
        Op::GetLocal { index: 0 }
            | Op::PushScope
            | Op::FindPropStrict { .. }
            | Op::FindProperty { .. }
            | Op::GetLex { .. }
            | Op::Nop
    )
}
