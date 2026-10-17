//! Reusable SWF source adaptation, timeline evaluation, and vector symbol generation.
//!
//! `framewright` turns authored Flash sources into resource-neutral vector symbols
//! and stepped placement timelines. It never reads repository paths, a Godot
//! project, or application state: every input arrives as bytes or as an explicit
//! argument, and every output is an owned value.
