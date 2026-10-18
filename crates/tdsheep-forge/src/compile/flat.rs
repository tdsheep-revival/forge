//! The map's composition policy: which clock, which identity and which names a
//! map composes its artwork with.
//!
//! The walk, the bake of a clip-depth mask, a filter chain and a blend mode, the
//! clip serialization and the canonical signatures are the generic composition
//! of [`framewright::timeline::compose`]; this module owns only what a map's
//! runtime makes different, and nothing else:
//!
//! - **One clock.** A map plays every clip at the rate its source header was
//!   authored with, so [`MapPolicy::rate`] returns that rate for every
//!   character, however deep a nested clip may be.
//! - **Content-addressed symbols.** A bake is keyed by the digest of its own
//!   body and bounds, so two equal bakes anywhere in the map share one asset,
//!   and a filtered static character is keyed by its filter chain. The key text
//!   is the recorded one — `kind:sha256_20(body|bounds)` — because a delivered
//!   asset's name is derived from it.
//! - **Generated element names.** A bake names its own `clipPath` and filter
//!   elements, and its body is delivered as markup, so those names are part of
//!   what the map publishes; [`MapPolicy`] rebuilds them from the recorded
//!   signature scheme.
//! - **Named entries.** The scene names the node every drawing becomes, so the
//!   policy asks the composer for each drawing's road, and [`label`] renders
//!   that structured road back into the recorded source path.
//!
//! Everything a map does on top of composition — layer selection and Z, world
//! anchors and entity sorting, guide recognition and omission, shape-asset
//! emission, sprite decomposition, effect periods and per-tick baking, and the
//! asset/node/diagnostic assembly — stays in [`super::map`].

use std::cell::RefCell;
use std::collections::BTreeSet;

use framewright::core::color::ColorTransform;
use framewright::core::geometry::{FrameRate, Matrix, Rect};
use framewright::core::ids::CharacterId;
/// The number formatter the map's markup shares with the library.
///
/// The size passes rewrite an asset's markup and rebuild its coordinates with
/// the compiler's own formatter, so they read it here; it is the library's
/// implementation, re-exported rather than copied.
pub(crate) use framewright::render::svg::number;
use framewright::source::Document;
use framewright::timeline::compose::{
    Bake, BakeSource, Composer, Entry, Policy, RoadStep, StepKind, bounds_signature,
    entry_signature, filter_signature,
};
use sha2::{Digest, Sha256};

/// The map's composition policy.
///
/// See the module documentation for what the policy decides.
pub(crate) struct MapPolicy {
    /// The document's single authored rate, which every clip plays at.
    rate: FrameRate,
    /// Every symbol key decided so far, in registration order.
    ///
    /// A bake's generated identity digests the keys of the drawings it holds,
    /// and a policy is not handed the composer's symbol table, so the keys it
    /// decides are mirrored here: one key per registered symbol, in the
    /// composer's own registration order, which is exactly the order a symbol's
    /// index counts in.
    keys: RefCell<Vec<String>>,
    /// Whether a key has already been mirrored.
    known: RefCell<BTreeSet<String>>,
}

impl MapPolicy {
    /// Creates the policy of one document.
    pub(crate) fn new(document: &Document) -> Self {
        Self {
            rate: document.header.frame_rate,
            keys: RefCell::new(Vec::new()),
            known: RefCell::new(BTreeSet::new()),
        }
    }

    /// Mirrors one key, once, in registration order.
    fn remember(&self, key: &str) {
        if self.known.borrow_mut().insert(key.to_string()) {
            self.keys.borrow_mut().push(key.to_string());
        }
    }

    /// Returns the key of the symbol one entry draws.
    fn entry_key(&self, entry: &Entry) -> String {
        self.keys.borrow()[entry.symbol].clone()
    }
}

impl Policy for MapPolicy {
    /// A map has one authored rate for the whole document.
    fn rate(&self, _document: &Document, _character: CharacterId) -> FrameRate {
        self.rate
    }

    /// Returns the map's content-addressed key for one symbol.
    ///
    /// A character symbol keeps the identity the source authored; every bake is
    /// addressed by the digest of its own body and bounds, which is what makes
    /// two equal bakes one asset and keeps the recorded key text.
    fn key(&self, source: &BakeSource<'_>, body: &str, bounds: Rect) -> String {
        let key = match source.kind {
            Bake::Character => format!("character:{}", character_of(source)),
            kind => format!(
                "{}:{}",
                kind.name(),
                digest(&format!("{body}|{}", bounds_signature(bounds)))
            ),
        };
        self.remember(&key);
        key
    }

    /// Returns the generated SVG identity one symbol's own elements are named
    /// with, in the map's recorded scheme.
    fn identifier(&self, source: &BakeSource<'_>) -> String {
        match source.kind {
            // A character's own body names itself after the character.
            Bake::Character => format!("static_{}", character_of(source)),
            // A filtered static character is identified by its filter chain
            // together with the character, the recorded scheme; the composer's
            // own signature carries the chain alone.
            Bake::Filter => identifier(
                "filter",
                &format!(
                    "{}|{}",
                    character_of(source),
                    filter_signature(source.filters)
                ),
            ),
            // A mask span and a filtered subtree sign their kind, both entry
            // lists, and the filter chain they apply.
            Bake::Mask | Bake::Group => identifier(
                source.kind.name(),
                &format!(
                    "{}|{}|{}|{}",
                    source.kind.name(),
                    entry_signature(source.masks, |entry| self.entry_key(entry)),
                    entry_signature(source.targets, |entry| self.entry_key(entry)),
                    filter_signature(source.filters),
                ),
            ),
            // A blend names the mode in place of a filter chain.
            Bake::Blend => identifier(
                "blend",
                &format!(
                    "blend|{}|{}|{}",
                    source.mode.expect("a blend bake carries its mode"),
                    entry_signature(source.masks, |entry| self.entry_key(entry)),
                    entry_signature(source.targets, |entry| self.entry_key(entry)),
                ),
            ),
        }
    }

    /// The scene names the node every drawing becomes, so it needs the road.
    fn names_entries(&self) -> bool {
        true
    }
}

/// One flattened drawing, with the source path the scene names it after.
///
/// The composer's own [`Entry`] carries the structured road; the scene draws the
/// path text on the node, so the walk resolves each drawing's road into the
/// recorded label once as it is produced.
pub(crate) struct Drawing {
    /// Symbol the drawing paints, as an index into the composer's symbols.
    pub(crate) symbol: usize,
    /// Transform from the flattened root space.
    pub(crate) matrix: Matrix,
    /// Color transform the drawing carries, absent when it changes nothing.
    pub(crate) color: Option<ColorTransform>,
    /// Source path of the drawing, from its road.
    pub(crate) label: String,
}

impl Drawing {
    /// Labels one composed drawing with the path its road names.
    pub(crate) fn of(entry: &Entry) -> Self {
        Self {
            symbol: entry.symbol,
            matrix: entry.matrix,
            color: entry.color,
            label: label(&entry.road),
        }
    }
}

/// Renders one drawing's road back into its recorded source path.
///
/// The road is the structured path a drawing was reached through, root first;
/// the text is the path the walk has always produced (`root`, then
/// `depth{d}#{i}`, `mask{d}#{i}` and `blend{d}#{i}` per step), so a reader
/// follows a baked drawing back to the placement it came from and no consumer
/// has to parse a symbol key.
pub(crate) fn label(road: &[RoadStep]) -> String {
    let mut text = String::from("root");
    for step in road.iter().skip(1) {
        let prefix = match step.kind {
            StepKind::Root => continue,
            StepKind::Depth => "depth",
            StepKind::Mask => "mask",
            StepKind::Blend => "blend",
        };
        let depth = step.depth.expect("a named step sits at a depth");
        let instance = step.instance.expect("a named step placed an instance");
        text.push_str(&format!("/{prefix}{}#{}", depth.get(), instance));
    }
    text
}

/// The composer of one map document.
pub(crate) type MapComposer<'a> = Composer<'a, MapPolicy>;

/// Returns the character a character symbol preserves.
fn character_of(source: &BakeSource<'_>) -> CharacterId {
    source
        .character
        .expect("a character-derived identity names its character")
}

/// Returns a generated SVG identity for one signature.
fn identifier(prefix: &str, signature: &str) -> String {
    format!("{prefix}_{}", digest(signature))
}

/// Returns the short content digest the keys and generated identities use.
///
/// Twenty hexadecimal digits of a SHA-256 keep the keys and the generated SVG
/// ids small while making a collision between two different bodies negligible,
/// which is what lets equal artwork share one symbol. The text is the recorded
/// scheme's, because both a delivered asset's name and the markup's own ids are
/// derived from it.
fn digest(value: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(value.as_bytes());
    let bytes = hasher.finalize();
    let mut text = String::with_capacity(20);
    for byte in bytes.iter().take(10) {
        text.push_str(&format!("{byte:02x}"));
    }
    text
}

#[cfg(test)]
mod tests {
    use framewright::fixtures::{Drawing as FixtureDrawing, Movie, Rgba, TagList};
    use framewright::timeline::clock::Time;

    use super::*;

    /// A map with one clip-depth mask span over one artwork placement.
    fn masked_document() -> Document {
        let mut tags = TagList::new();
        tags.shape(
            1,
            &FixtureDrawing::solid_rect(Rgba::rgb(255, 255, 255), 0.0, 0.0, 20.0, 20.0),
        );
        tags.shape(
            2,
            &FixtureDrawing::solid_rect(Rgba::rgb(10, 20, 30), 0.0, 0.0, 8.0, 6.0),
        );
        let mut group = TagList::new();
        group.place_masked(1, 1, 2).place(2, 2).show_frame();
        tags.sprite(60, 1, &group);
        tags.export(60, "m1");
        let bytes = Movie::new().tags(&tags).build_fws();
        Document::load(&bytes).expect("a synthetic source loads")
    }

    #[test]
    fn symbols_report_their_bake_and_a_road_names_its_path() {
        let document = masked_document();
        let character = document.exports["m1"];
        let rate = document.header.frame_rate;
        let mut composer = Composer::new(&document, MapPolicy::new(&document));

        let entries = composer
            .flatten_frame(character, 0, rate, Time::ZERO)
            .expect("one authored frame flattens");

        // The kinds are structural, so a test reads them instead of parsing a key.
        assert!(
            composer
                .symbols()
                .iter()
                .any(|symbol| symbol.kind == Bake::Character),
            "the mask and the artwork each register their own character symbol"
        );
        let mask = entries
            .iter()
            .find(|entry| composer.symbol(entry.symbol).expect("a symbol").kind == Bake::Mask)
            .expect("the covered span bakes one mask symbol");

        // A labeled node's road resolves to the path the walk recorded.
        assert_eq!(label(&mask.road), "root/mask1#1");
    }
}
