# Material lighting

[Dependency graph and acceptance](plan.md)

Start at 467d5d13. Implement the five requested changes in sequence on main. Keep existing serialized scenes valid. Make new effects optional, avoid full-screen resources on the ordinary path and document lower-cost choices. Target the built-in mesh renderer and project schema. Preserve custom shader compatibility where possible and document changes to the public Rust and WGSL contracts.

Check the authored path in engine-project and the GPU result through engine-render-pipeline or engine-desktop. Run the relevant cargo test --locked target for each node, including explicit GPU readback tests on a supported device. Check default parity and feature interaction. Distinguish approximations and offline work from measured rendering costs. Tests on a high-end adapter do not establish performance on a smaller GPU.
