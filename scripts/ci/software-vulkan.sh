#!/usr/bin/env bash
# Run from a fresh Linux checkout after building the three integration tests.
set -euo pipefail

build_vrooom() (
    cd vrooom
    git rev-parse HEAD
    cargo build --workspace --release --locked
    test -s target/release/libvulkan_vrooom.so
    sed -e "s|@LIBRARY_PATH@|$PWD/target/release/libvulkan_vrooom.so|g" \
        -e 's|@API_VERSION@|1.4.369|g' vrooom_icd.json.in > vrooom_icd_release.json
)

# Rust's test harness exits successfully for zero matches. Require exactly one pass.
run_test() {
    local binary=$1 name=$2 log=$3
    local -a matches=(target/debug/deps/"$binary"-*)
    local -a executables=()
    for path in "${matches[@]}"; do
        if [[ -f $path && -x $path ]]; then executables+=("$path"); fi
    done
    if (( ${#executables[@]} != 1 )); then
        printf 'Expected one executable for %s\n' "$binary" >&2
        return 1
    fi
    timeout 180s /usr/bin/time -f 'elapsed_s=%e peak_rss_kib=%M' \
        "${executables[0]}" --include-ignored --exact "$name" --nocapture 2>&1 | tee "$log" || return 1
    grep -q '^test result: ok\. 1 passed;' "$log"
}

measure_pixels() {
    local output=$1 trial
    for trial in 1 2 3 4 5; do
        export ENGINE_PARITY_OUTPUT="$output/$trial"
        mkdir "$ENGINE_PARITY_OUTPUT" || return 1
        run_test backend_parity vulkan_api_renders_the_exact_expected_pixels \
            "$output/pixels-$trial.log" || return 1
        sha256sum "$ENGINE_PARITY_OUTPUT"/scene-{0..5}.png >> "$output/images.sha256" || return 1
        if (( trial > 1 )); then
            diff -qr "$output/1" "$ENGINE_PARITY_OUTPUT" || return 1
        fi
    done
    touch "$output/pixels-complete"
}

probe() {
    local output=$1 feature=$2 binary=$3 test_name=$4
    if grep -qx "$feature=false" "$output/adapter.log"; then
        printf '%s unsupported\n' "$feature"
    elif grep -qx "$feature=true" "$output/adapter.log" &&
        run_test "$binary" "$test_name" "$output/$feature.log"; then
        printf '%s passed\n' "$feature"
    else
        printf '%s failed\n' "$feature"
        return 1
    fi
}

main() {
    local output="$PWD/evidence/$1" expected device failed=0
    if [[ $1 == compare ]]; then
        export ENGINE_PARITY_IMAGES="$PWD/evidence"
        run_test backend_parity software_images::reject_other_differences evidence/regression.log
        run_test backend_parity software_images::compare_drivers evidence/comparison.log
        grep -q 'All six captures compared' evidence/comparison.log
        return
    fi
    mkdir -p evidence
    mkdir "$output"
    case "$1" in
        lavapipe)
            local manifests=(/usr/share/vulkan/icd.d/lvp_icd*.json)
            [[ ${#manifests[@]} == 1 ]]
            export VK_DRIVER_FILES="${manifests[0]}"
            expected=llvmpipe
            dpkg-query -W mesa-vulkan-drivers > "$output/version.txt"
            ;;
        vrooom)
            build_vrooom | tee "$output/version.txt"
            export VK_DRIVER_FILES="$PWD/vrooom/vrooom_icd_release.json"
            expected=vrooom
            ;;
        *) printf 'Expected lavapipe, vrooom or compare\n' >&2; exit 2 ;;
    esac
    test -s "$VK_DRIVER_FILES"
    cp "$VK_DRIVER_FILES" "$output/icd.json"
    vulkaninfo --summary | tee "$output/vulkaninfo.txt"
    device=$(sed -nE 's/^[[:space:]]*deviceName[[:space:]]*=[[:space:]]*//p' "$output/vulkaninfo.txt")
    if [[ ${device,,} != *"$expected"* || $device == *$'\n'* ]]; then
        printf 'Expected one %s device, found %s\n' "$expected" "$device" >&2
        exit 1
    fi
    export ENGINE_PARITY_DEVICE="$device"
    printf 'Selected ICD %s for %s\n' "$VK_DRIVER_FILES" "$device"
    run_test backend_parity vulkan_adapter_capabilities "$output/adapter.log"
    measure_pixels "$output" || failed=1
    probe "$output" compute gpu_indirect \
        every_cube_face_mip_and_lightmap_is_uploaded_without_srgb_or_exposure | tee "$output/compute.txt" || failed=1
    probe "$output" ray_query engine_render_rt \
        software_vulkan::ray_query_readback | tee "$output/ray_query.txt" || failed=1
    return "$failed"
}

main "$@"
