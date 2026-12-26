#!/usr/bin/env bash
# Run each example by itself after building, so timing excludes compilation.
set -euo pipefail

cpu() {
    local package=$1 example=$2
    shift 2
    local label=$example
    if (( $# )); then label="$example${1#-}"; fi
    local output="evidence/$label.jsonl"
    printf '%s\n' "$package $example --full $*" >> evidence/commands.txt
    timeout -k 30s 50m cargo build --locked --release -p "$package" --example "$example"
    df -h . >> evidence/host.txt
    timeout -k 30s 30m /usr/bin/time -f 'process_peak_rss_kib=%M' -o "evidence/$label.rss" \
        "target/release/examples/$example" --full "$@" > "$output"
    python3 scripts/ci/opt_evidence.py "$label" "$output" > "evidence/$label.md"
    cat "evidence/$label.md" >> "$GITHUB_STEP_SUMMARY"
}

world_extension() {
    local name=$1
    local matches=(crates/*/examples/"$name".rs crates/*/examples/"$name"/main.rs)
    if (( ${#matches[@]} == 0 )); then
        printf '%s unavailable in this revision.\n\n' "$name" | tee -a evidence/world.txt >> "$GITHUB_STEP_SUMMARY"
        return
    fi
    [[ ${#matches[@]} == 1 ]]
    local crate=${matches[0]%/examples/*}
    cpu "${crate##*/}" "$name"
}

probe_log() {
    # Rust module separators are invalid in artifact paths, but required by --exact.
    printf 'evidence/%s-%s.log' "$1" "${2//::/_}"
}

probe() {
    local target=$1 binary=$2 name=$3
    local log
    log=$(probe_log "$binary" "$name")
    timeout -k 30s 5m cargo test --locked -p engine-render-pipeline "$target" "$binary" \
        -- --ignored --exact "$name" --nocapture 2>&1 | tee "$log"
    grep -q '^test result: ok\. 1 passed;' "$log"
    printf 'Passed on Lavapipe: %s\n\n' "$name" >> "$GITHUB_STEP_SUMMARY"
}

lavapipe() {
    local manifests=(/usr/share/vulkan/icd.d/lvp_icd*.json)
    printf 'Software Vulkan correctness only. GPU acoustics excludes CPU adapters. Hardware timing unavailable.\n\n' \
        | tee evidence/coverage.txt >> "$GITHUB_STEP_SUMMARY"
    if (( ${#manifests[@]} == 0 )); then
        printf 'Unsupported: no Lavapipe ICD. No probes ran.\n' | tee -a evidence/coverage.txt >> "$GITHUB_STEP_SUMMARY"
        return
    fi
    [[ ${#manifests[@]} == 1 ]]
    export VK_DRIVER_FILES="${manifests[0]}" WGPU_BACKEND=vulkan
    dpkg-query -W mesa-vulkan-drivers >> evidence/host.txt
    vulkaninfo --summary > evidence/vulkaninfo.txt
    local device
    device=$(sed -nE 's/^[[:space:]]*deviceName[[:space:]]*=[[:space:]]*//p' evidence/vulkaninfo.txt)
    [[ ${device,,} == *llvmpipe* && $device != *$'\n'* ]]
    timeout -k 30s 45m cargo test --locked --no-run -p engine-render-pipeline \
        --test gpu_visibility_indirect --test gpu_particles --example opt_light_shafts
    probe --test gpu_visibility_indirect actual_hiz_masks_compact_and_draw_indexed_and_nonindexed_tiles
    probe --test gpu_particles budget::batched_ticks_match_pools_and_preserve_the_warning
    probe --test gpu_particles budget::budgeted_soft_draws_respect_the_opaque_edge
    probe --example opt_light_shafts crossed_shafts_survive_cuts_and_depth_occlusion
}

main() {
    if [[ $1 == check-log-names ]]; then
        [[ $(probe_log gpu_particles budget::draw::edge) == evidence/gpu_particles-budget_draw_edge.log ]]
        [[ $(probe_log gpu_visibility_indirect plain) == evidence/gpu_visibility_indirect-plain.log ]]
        return
    fi
    shopt -s nullglob
    mkdir evidence
    { git rev-parse HEAD; rustc -vV; lscpu; df -h .; } > evidence/host.txt
    REPLAY_CPU=$(awk -F': ' '/^model name/ {print $2; exit}' /proc/cpuinfo)
    test -n "$REPLAY_CPU"
    export REPLAY_CPU
    printf '### %s on %s\n\n' "$1" "$REPLAY_CPU" >> "$GITHUB_STEP_SUMMARY"
    case "$1" in
        simulation)
            cpu engine-core opt_swarm_simulation
            cpu engine-navigation opt_flow_fields
            cpu engine-acoustics opt_reflection_search
            ;;
        scenes)
            cpu engine-project-sim opt_boss_lod
            cpu engine-project-sim opt_boss_lod --half-rate
            cpu engine-project opt_swarm_extraction
            ;;
        world)
            cpu engine-render-pipeline opt_instance_upload
            cpu engine-streaming opt_world_lods
            cpu engine-streaming opt_world_workers
            world_extension opt_world_cache
            ;;
        lavapipe) lavapipe ;;
        *) printf 'Unknown group: %s\n' "$1" >&2; exit 2 ;;
    esac
}

main "$@"
