//! Start-up check for the x86-64-v3 instruction-set baseline.
//!
//! Every x86_64 build of the engine and of games built with it is compiled with
//! `-C target-cpu=x86-64-v3` (`.cargo/config.toml`, the game template and the
//! `engine-tooling` compiler), so the code may use AVX2 and FMA anywhere. A CPU
//! without them would fault with an illegal instruction at some arbitrary point;
//! [`require_cpu_baseline`], called as the first statement of every `main`, turns
//! that into a clear message instead. Code that runs before `main` (static
//! initializers, the Rust runtime start-up, dynamic-library constructors) is not
//! covered, and the check is itself compiled for the baseline, so it is kept scalar and
//! allocation-free but remains best-effort; `docs/platforms.md` states this residual
//! risk.
//!
//! The probe reads CPUID directly. `is_x86_feature_detected!` cannot be used here:
//! it folds to `true` for features enabled at compile time, which under the
//! baseline flags are exactly the ones being checked.

use std::fmt;

/// The x86 features the baseline requires at run time, by their `target_feature`
/// names. AVX2 and FMA are the two that distinguish x86-64-v3 from the CPUs that
/// still ship with only AVX (Sandy Bridge, Ivy Bridge) or SSE4.
pub const REQUIRED_X86_FEATURES: [&str; 2] = ["avx2", "fma"];

/// Exit status of a `main` that stops because the CPU lacks the baseline.
pub const CPU_BASELINE_EXIT_CODE: i32 = 1;

/// The CPU lacks features the x86-64-v3 build baseline requires.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CpuBaselineError {
    missing: Vec<&'static str>,
}

impl CpuBaselineError {
    /// The required features the probe reported as missing, in
    /// [`REQUIRED_X86_FEATURES`] order.
    pub fn missing(&self) -> &[&'static str] {
        &self.missing
    }
}

impl fmt::Display for CpuBaselineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "this CPU does not support AVX2/FMA, required by this game (missing: {})",
            self.missing.join(", ")
        )
    }
}

impl std::error::Error for CpuBaselineError {}

/// Check the host CPU against the x86-64-v3 baseline. Always succeeds on other
/// architectures (aarch64 and wasm32 have no such baseline).
///
/// # Errors
///
/// Returns [`CpuBaselineError`] naming the missing features when an x86_64 CPU
/// lacks AVX2 or FMA, or does not report OSXSAVE (the YMM state in XCR0 is not
/// verified).
pub fn check_cpu_baseline() -> Result<(), CpuBaselineError> {
    #[cfg(target_arch = "x86_64")]
    {
        let features = cpuid::HostFeatures::read();
        check_cpu_baseline_with(|feature| features.has(feature))
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        Ok(())
    }
}

/// [`check_cpu_baseline`] with an injected feature probe: `has_feature` receives
/// each name in [`REQUIRED_X86_FEATURES`] and reports whether the CPU has it.
///
/// # Errors
///
/// Returns [`CpuBaselineError`] listing every feature the probe reported missing.
pub fn check_cpu_baseline_with(
    has_feature: impl Fn(&'static str) -> bool,
) -> Result<(), CpuBaselineError> {
    let missing: Vec<&'static str> = REQUIRED_X86_FEATURES
        .into_iter()
        .filter(|feature| !has_feature(feature))
        .collect();
    if missing.is_empty() {
        Ok(())
    } else {
        Err(CpuBaselineError { missing })
    }
}

/// Stop the process with a clear message when the CPU lacks the baseline: prints
/// `error: <reason>` to stderr and exits with [`CPU_BASELINE_EXIT_CODE`]. Call it
/// as the first statement of `main`, before anything else runs.
///
/// This crate is itself compiled for x86-64-v3, so the check must not depend on the
/// compiler leaving AVX out of general code. It therefore stays scalar and
/// allocation-free: CPUID yields two bools, the message is one of three static
/// strings, and it is written with a single `write_all` on the (precompiled,
/// baseline-free) standard library's stderr before `process::exit`. No `Vec`,
/// `format!` or `Display` code of this crate runs on the failure path. This is
/// best-effort, as the compiler may still choose VEX encodings for these few
/// instructions; `docs/platforms.md` records the residual risk.
#[inline(never)]
pub fn require_cpu_baseline() {
    #[cfg(target_arch = "x86_64")]
    {
        let features = cpuid::HostFeatures::read();
        if let Some(message) = baseline_failure_message(features.avx2(), features.fma()) {
            exit_cpu_baseline(message);
        }
    }
}

/// The start-up message for a CPU with the given AVX2 and FMA support, or `None`
/// when it meets the baseline. The texts equal `error: {CpuBaselineError}` plus a
/// newline, kept static so the failure path formats nothing.
#[cfg(any(target_arch = "x86_64", test))]
#[inline(never)]
fn baseline_failure_message(avx2: bool, fma: bool) -> Option<&'static str> {
    match (avx2, fma) {
        (true, true) => None,
        (false, true) => Some(
            "error: this CPU does not support AVX2/FMA, required by this game (missing: avx2)\n",
        ),
        (true, false) => Some(
            "error: this CPU does not support AVX2/FMA, required by this game (missing: fma)\n",
        ),
        (false, false) => Some(
            "error: this CPU does not support AVX2/FMA, required by this game \
             (missing: avx2, fma)\n",
        ),
    }
}

/// Write `message` to stderr in one call and exit with [`CPU_BASELINE_EXIT_CODE`].
#[cfg(target_arch = "x86_64")]
#[cold]
#[inline(never)]
fn exit_cpu_baseline(message: &'static str) -> ! {
    use std::io::Write;
    // Nothing useful can be done if stderr is closed; exit with the status anyway.
    let _ = std::io::stderr().write_all(message.as_bytes());
    std::process::exit(CPU_BASELINE_EXIT_CODE);
}

#[cfg(target_arch = "x86_64")]
mod cpuid {
    use std::arch::x86_64::{__cpuid, __cpuid_count};

    /// CPUID leaf 1, ECX: FMA, OSXSAVE (the OS saves extended register state) and AVX.
    const LEAF1_ECX_FMA: u32 = 1 << 12;
    const LEAF1_ECX_OSXSAVE: u32 = 1 << 27;
    const LEAF1_ECX_AVX: u32 = 1 << 28;
    /// CPUID leaf 7 sub-leaf 0, EBX: AVX2.
    const LEAF7_EBX_AVX2: u32 = 1 << 5;

    /// The baseline-relevant CPUID bits of the host. AVX2 and FMA count only when
    /// AVX and OSXSAVE are also set, as an AVX-capable CPU under an OS (or
    /// hypervisor) that does not save the YMM state cannot execute them. XCR0 is
    /// not read: `_xgetbv` is `unsafe`, which this crate allows only in its audited
    /// Windows FFI module, and OSXSAVE without YMM state is not seen in practice.
    pub(super) struct HostFeatures {
        avx2: bool,
        fma: bool,
    }

    impl HostFeatures {
        #[inline(never)]
        pub(super) fn read() -> Self {
            let max_leaf = __cpuid(0).eax;
            let leaf1 = __cpuid(1).ecx;
            let avx_usable = leaf1 & LEAF1_ECX_AVX != 0 && leaf1 & LEAF1_ECX_OSXSAVE != 0;
            let leaf7 = if max_leaf >= 7 {
                __cpuid_count(7, 0).ebx
            } else {
                0
            };
            Self {
                avx2: avx_usable && leaf7 & LEAF7_EBX_AVX2 != 0,
                fma: avx_usable && leaf1 & LEAF1_ECX_FMA != 0,
            }
        }

        pub(super) fn avx2(&self) -> bool {
            self.avx2
        }

        pub(super) fn fma(&self) -> bool {
            self.fma
        }

        pub(super) fn has(&self, feature: &str) -> bool {
            match feature {
                "avx2" => self.avx2,
                "fma" => self.fma,
                _ => false,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Fails when an x86_64 build lost the x86-64-v3 flags, for example because a
    /// `RUSTFLAGS` environment variable replaced the `.cargo/config.toml` rustflags.
    #[cfg(target_arch = "x86_64")]
    #[test]
    #[allow(
        clippy::assertions_on_constants,
        reason = "the guard checks compile-time target features, which are constants by design"
    )]
    fn baseline_is_x86_64_v3() {
        assert!(
            cfg!(target_feature = "avx2") && cfg!(target_feature = "fma"),
            "x86_64 builds must use -C target-cpu=x86-64-v3 (avx2 {}, fma {}); \
             a RUSTFLAGS override drops the .cargo/config.toml rustflags",
            cfg!(target_feature = "avx2"),
            cfg!(target_feature = "fma"),
        );
    }

    #[test]
    fn probe_with_every_feature_passes() {
        assert_eq!(check_cpu_baseline_with(|_| true), Ok(()));
    }

    #[test]
    fn probe_missing_fma_names_it() {
        let error = check_cpu_baseline_with(|feature| feature != "fma").unwrap_err();
        assert_eq!(error.missing(), ["fma"]);
        assert_eq!(
            error.to_string(),
            "this CPU does not support AVX2/FMA, required by this game (missing: fma)"
        );
    }

    #[test]
    fn probe_missing_everything_lists_both_in_order() {
        let error = check_cpu_baseline_with(|_| false).unwrap_err();
        assert_eq!(error.missing(), ["avx2", "fma"]);
        assert!(
            error
                .to_string()
                .starts_with("this CPU does not support AVX2/FMA")
        );
    }

    #[test]
    fn probe_sees_only_required_features() {
        let seen = std::cell::RefCell::new(Vec::new());
        let _ = check_cpu_baseline_with(|feature| {
            seen.borrow_mut().push(feature);
            true
        });
        assert_eq!(*seen.borrow(), REQUIRED_X86_FEATURES);
    }

    /// The static start-up messages must match `error: {CpuBaselineError}` for every
    /// combination, so `require_cpu_baseline` and `check_cpu_baseline` agree.
    #[test]
    fn static_failure_messages_match_the_error_display() {
        for (avx2, fma) in [(true, true), (false, true), (true, false), (false, false)] {
            let expected = check_cpu_baseline_with(|feature| match feature {
                "avx2" => avx2,
                "fma" => fma,
                _ => false,
            })
            .err()
            .map(|error| format!("error: {error}\n"));
            assert_eq!(
                baseline_failure_message(avx2, fma).map(str::to_owned),
                expected,
                "avx2 {avx2}, fma {fma}"
            );
        }
    }

    /// The machine running the tests executes x86-64-v3 code already, so its CPUID
    /// must report the baseline; this exercises the real probe end to end.
    #[cfg(target_arch = "x86_64")]
    #[test]
    fn host_cpuid_reports_the_baseline() {
        assert_eq!(check_cpu_baseline(), Ok(()));
    }
}
