//! The descriptor list of every world-building component.
use crate::ComponentDescriptor;

/// Authored component descriptors for every world-building feature.
pub fn component_descriptors() -> Vec<ComponentDescriptor> {
    let mut result = Vec::new();
    result.extend(super::coordinates::component::component_descriptors());
    result.extend(super::terrain::component::component_descriptors());
    result.extend(super::foliage::component::component_descriptors());
    result.extend(super::water::component::component_descriptors());
    result.extend(super::streaming::component::component_descriptors());
    result.extend(super::pcg::component::component_descriptors());
    result.extend(super::tilemap::component::component_descriptors());
    result
}
