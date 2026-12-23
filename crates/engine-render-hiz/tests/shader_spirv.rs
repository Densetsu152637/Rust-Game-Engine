//! The SPIR-V naga writes for the Hi-Z shaders when it clamps image reads itself,
//! as wgpu asks for on Vulkan devices without robust image access. Needs no GPU.
//!
//! With unsigned coordinates naga 30.0.1 builds the clamp's vector of ones from
//! signed constants, which is invalid SPIR-V that naga itself does not reject.
//! This checks that one rule, not the whole of SPIR-V validity.

use std::collections::HashMap;

use naga::back::spv;
use naga::proc::{BoundsCheckPolicies, BoundsCheckPolicy};

const OP_TYPE_VECTOR: u32 = 23;
const OP_CONSTANT_TRUE: u32 = 41;
const OP_CONSTANT_FALSE: u32 = 42;
const OP_CONSTANT: u32 = 43;
const OP_CONSTANT_COMPOSITE: u32 = 44;
const OP_CONSTANT_NULL: u32 = 46;
/// Words before the first instruction of a module.
const HEADER_WORDS: usize = 5;

fn clamped_spirv(label: &str, source: &str) -> Vec<u32> {
    let module = naga::front::wgsl::parse_str(source)
        .unwrap_or_else(|e| panic!("{label}: {}", e.emit_to_string(source)));
    let info = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .unwrap_or_else(|e| panic!("{label}: {e:?}"));
    let options = spv::Options {
        bounds_check_policies: BoundsCheckPolicies {
            image_load: BoundsCheckPolicy::Restrict,
            ..Default::default()
        },
        ..Default::default()
    };
    spv::write_vec(&module, &info, &options, None).unwrap_or_else(|e| panic!("{label}: {e:?}"))
}

/// Asserts that every constant vector is built from constants of its component
/// type, and returns how many there are.
fn check_constant_vectors(label: &str, words: &[u32]) -> usize {
    // Vector type id to component type id, and constant id to its type id.
    let mut vectors = HashMap::new();
    let mut constants = HashMap::new();
    let mut checked = 0;
    let mut rest = &words[HEADER_WORDS..];
    while let Some(&first) = rest.first() {
        let (instruction, tail) = rest.split_at((first >> 16) as usize);
        rest = tail;
        match first & 0xffff {
            OP_TYPE_VECTOR => {
                vectors.insert(instruction[1], instruction[2]);
            }
            OP_CONSTANT_TRUE | OP_CONSTANT_FALSE | OP_CONSTANT | OP_CONSTANT_NULL => {
                constants.insert(instruction[2], instruction[1]);
            }
            OP_CONSTANT_COMPOSITE => {
                constants.insert(instruction[2], instruction[1]);
                if let Some(component) = vectors.get(&instruction[1]) {
                    for id in &instruction[3..] {
                        assert_eq!(
                            constants.get(id),
                            Some(component),
                            "{label}: constant vector %{} has a part of another type",
                            instruction[2]
                        );
                    }
                    checked += 1;
                }
            }
            _ => {}
        }
    }
    checked
}

#[test]
fn clamped_image_reads_are_well_typed() {
    for (label, source) in [
        ("base", include_str!("../src/base.wgsl")),
        ("reduce", include_str!("../src/reduce.wgsl")),
        ("query", include_str!("../src/query.wgsl")),
    ] {
        let checked = check_constant_vectors(label, &clamped_spirv(label, source));
        // Each shader reads with vector coordinates, so the clamp adds one.
        assert!(checked > 0, "{label}: no constant vector was checked");
    }
}
