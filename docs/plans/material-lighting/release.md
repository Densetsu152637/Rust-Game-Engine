# Material lighting

[Dependency graph and acceptance](plan.md)

Start at 467d5d13. Implement the five requested changes in sequence on main. Keep existing serialized scenes valid. Make new effects optional, avoid full-screen resources on the ordinary path and document lower-cost choices. Target the built-in mesh renderer and project schema. Preserve custom shader compatibility where possible and document changes to the public Rust and WGSL contracts.

Check the authored path in engine-project and the GPU result through engine-render-pipeline or engine-desktop. Run the relevant cargo test --locked target for each node, including explicit GPU readback tests on a supported device. Check default parity and feature interaction. Distinguish approximations and offline work from measured rendering costs. Tests on a high-end adapter do not establish performance on a smaller GPU.

At 1920 × 1080, report incremental passes, material texture samples and transient GPU bytes against disabled effects. On the lower-cost paths allow no new full-screen passes or transient full-frame targets. Limit masks to one base sample per cutout pass, emission and occlusion to two extra samples in total, constant coat and sheen to zero added samples, inexpensive glass to ordinary blending and baked geometry to at most two extra samples. Count geometry and persistent texture storage separately. Document a fallback if a limit cannot be met.

For the independent Farwake timing experiment, compare the original native shader against rendering the sky once for both sky and ocean. Keep lettering native. Use matched frames at 3840 × 2160, warm up and repeat five times, compare output and report limitations.
