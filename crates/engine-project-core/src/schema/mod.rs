//! The authored document schemas, project loading and scene validation.
use crate::{
    Error, Result,
    input::{BindingMap, validate_bindings},
};
use bevy_ecs::prelude::Component;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Component as PathComponent, Path, PathBuf},
};

mod components;
mod docs;
mod files;
mod fog_volume_docs;
mod light_docs;
mod model;
mod particle_docs;
mod post_docs;
mod prefab;
mod project;
mod validate;

pub use components::*;
pub use docs::*;
#[doc(hidden)]
pub use files::{parse_scene, read_bounded};
pub use files::{confined_file, load_scene};
use model::Manifest;
pub use model::*;
#[doc(hidden)]
pub use prefab::prefab_entities;
use validate::identifier;
