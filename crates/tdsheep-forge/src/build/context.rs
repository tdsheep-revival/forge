//! Resolved build locations and the options one build runs with.
//!
//! Every path is explicit: a caller either accepts the recorded defaults or
//! names the location. Nothing here discovers a repository root, and nothing
//! reads the environment.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use framewright::core::geometry::FrameRate;
use framewright::core::ids::CharacterId;

use super::fingerprint::{CompilerIdentity, Toolchain};

/// Resolved build locations.
#[derive(Clone, Debug)]
pub struct BuildPaths {
    /// Directory holding `<resource>.swf` sources.
    pub assets: PathBuf,
    /// The user-supplied manifest to read.
    pub manifest: PathBuf,
    /// Directory receiving the `framewright/` tree.
    pub delivery: PathBuf,
    /// Directory for readable exports, records and staging.
    pub intermediate: PathBuf,
}

impl BuildPaths {
    /// The recorded defaults, rooted at a working directory.
    pub fn defaults(root: &Path) -> Self {
        Self {
            assets: root.join("inputs").join("swf"),
            manifest: root.join("inputs").join("sys_config.json"),
            delivery: root.join("outputs").join("delivered"),
            intermediate: root.join("outputs").join("intermediate"),
        }
    }

    /// The single self-contained tree downstream users copy.
    pub fn delivery_root(&self) -> PathBuf {
        self.delivery.join("framewright")
    }

    /// Directory holding the failures a build recorded.
    pub fn failures_dir(&self) -> PathBuf {
        self.intermediate.join("failures")
    }

    /// Directory holding the conversion records.
    pub fn records_dir(&self) -> PathBuf {
        self.intermediate.join("records")
    }

    /// Directory holding private staging directories.
    pub fn staging_root(&self) -> PathBuf {
        self.intermediate.join("staging")
    }

    /// The source file of one resource.
    pub fn source_path(&self, resource: &str) -> PathBuf {
        self.assets.join(format!("{resource}.swf"))
    }
}

/// The conversion profile a build runs under.
///
/// Monsters deliver the packed form under every profile, so `size` only records
/// a different conversion option; nothing about the delivered bytes changes.
/// Maps deliver the same scene structure under both profiles as well: the
/// profile selects the tile budget and the optimization chain, and this
/// baseline runs neither.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Profile {
    /// The default profile.
    Rendering,
    /// The size-focused profile.
    Size,
}

impl Profile {
    /// Parses a profile name.
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "rendering" => Some(Self::Rendering),
            "size" => Some(Self::Size),
            _ => None,
        }
    }

    /// Returns the recorded name of this profile.
    pub fn name(self) -> &'static str {
        match self {
            Self::Rendering => "rendering",
            Self::Size => "size",
        }
    }
}

/// One selectable conversion pipeline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Recipe {
    /// Monsters: compiled symbol timelines delivered as animation archives.
    Monsters,
    /// Maps: compiled display lists delivered as Godot scene packages.
    Maps,
}

impl Recipe {
    /// Every registered recipe, in declaration order.
    pub fn all() -> &'static [Self] {
        &[Self::Monsters, Self::Maps]
    }

    /// Returns the recipe a command name selects.
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "monsters" => Some(Self::Monsters),
            "maps" => Some(Self::Maps),
            _ => None,
        }
    }

    /// Returns the recipe's recorded name.
    pub fn name(self) -> &'static str {
        match self {
            Self::Monsters => "monsters",
            Self::Maps => "maps",
        }
    }

    /// Returns the delivered catalog path of this recipe.
    pub fn catalog_path(self) -> &'static str {
        match self {
            Self::Monsters => "monsters/catalog.zip",
            Self::Maps => "maps/catalog.json",
        }
    }

    /// Returns the profiles this recipe implements.
    pub fn profiles(self) -> &'static [Profile] {
        match self {
            Self::Monsters => &[Profile::Rendering, Profile::Size],
            Self::Maps => &[Profile::Rendering, Profile::Size],
        }
    }
}

/// What one build converts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BuildKind {
    /// One named recipe.
    One(Recipe),
    /// Every registered recipe.
    All,
}

impl BuildKind {
    /// Returns the kind a command name selects.
    pub fn parse(text: &str) -> Option<Self> {
        if text == "all" {
            return Some(Self::All);
        }
        Recipe::parse(text).map(Self::One)
    }

    /// Returns the recipes this kind runs, in declaration order.
    pub fn recipes(self) -> Vec<Recipe> {
        match self {
            Self::One(recipe) => vec![recipe],
            Self::All => Recipe::all().to_vec(),
        }
    }
}

/// Everything one build runs with.
#[derive(Clone, Debug)]
pub struct BuildOptions {
    /// Which recipes to run.
    pub kind: BuildKind,
    /// Resources or catalog keys to restrict the build to, in argument order.
    pub only: Vec<String>,
    /// Whether to convert every selected resource even when its record matches.
    pub force: bool,
    /// Whether to also write the readable animation data.
    pub debug_json: bool,
    /// The conversion profile.
    pub profile: Profile,
    /// Frame-rate overrides for nested clips, grouped by resource id.
    pub sprite_fps: BTreeMap<String, BTreeMap<CharacterId, FrameRate>>,
}

impl Default for BuildOptions {
    fn default() -> Self {
        Self {
            kind: BuildKind::All,
            only: Vec::new(),
            force: false,
            debug_json: false,
            profile: Profile::Rendering,
            sprite_fps: BTreeMap::new(),
        }
    }
}

impl BuildOptions {
    /// Returns the overrides that apply to one resource.
    pub fn overrides(&self, resource: &str) -> BTreeMap<CharacterId, FrameRate> {
        self.sprite_fps.get(resource).cloned().unwrap_or_default()
    }
}

/// Everything one build resolves once and every conversion reads.
///
/// The fingerprints are computed here rather than inside a recipe, so every
/// recipe of a build shapes and consumes them the same way.
pub struct BuildContext<'a> {
    /// Resolved build locations.
    pub paths: &'a BuildPaths,
    /// The options this build runs with.
    pub options: &'a BuildOptions,
    /// The Godot resource namespace the delivery is rooted at.
    pub namespace: &'static str,
    /// Compiler identity of the running build.
    pub compiler_identity: CompilerIdentity,
    /// Fingerprint of the delivered runtime layer.
    pub runtime_fingerprint: String,
    /// The external tool versions this build probed.
    pub toolchain: Toolchain,
}
