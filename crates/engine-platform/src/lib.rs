//! Host capabilities describe code paths, not installed devices or SDKs.
//!
//! ```
//! use engine_platform::{Capability, HostPlatform};
//!
//! let web = HostPlatform::Web;
//! let error = web.require(Capability::DesktopWindow).unwrap_err();
//! assert_eq!(error.platform, web);
//! assert!(!error.reason.is_empty());
//!
//! let report = HostPlatform::Linux.capabilities();
//! assert!(report.capabilities.iter().all(|status| status.implemented));
//! ```

#![deny(
    missing_docs,
    clippy::missing_errors_doc,
    clippy::missing_panics_doc,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_lines
)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

use serde::{Deserialize, Serialize};
use std::{error::Error, fmt, str::FromStr};

/// Operating-system family an engine host targets, chosen at compile time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum HostPlatform {
    /// Microsoft Windows desktop.
    Windows,
    /// Linux desktop.
    Linux,
    /// Apple macOS desktop.
    Macos,
    /// Google Android (no engine host yet).
    Android,
    /// Apple iOS (no engine host yet).
    Ios,
    /// Browser via `wasm32` (no engine host yet).
    Web,
    /// Any other target, such as a console.
    Unknown,
}

impl HostPlatform {
    /// Every platform, in declaration order.
    pub const ALL: [Self; 7] = [
        Self::Windows,
        Self::Linux,
        Self::Macos,
        Self::Android,
        Self::Ios,
        Self::Web,
        Self::Unknown,
    ];

    /// Platform this crate was compiled for.
    ///
    /// ```
    /// use engine_platform::HostPlatform;
    ///
    /// let host = HostPlatform::current();
    /// assert_eq!(host.name().parse::<HostPlatform>(), Ok(host));
    /// ```
    #[must_use]
    pub const fn current() -> Self {
        if cfg!(target_os = "windows") {
            Self::Windows
        } else if cfg!(target_os = "linux") {
            Self::Linux
        } else if cfg!(target_os = "macos") {
            Self::Macos
        } else if cfg!(target_os = "android") {
            Self::Android
        } else if cfg!(target_os = "ios") {
            Self::Ios
        } else if cfg!(target_arch = "wasm32") {
            Self::Web
        } else {
            Self::Unknown
        }
    }

    /// Stable lowercase name, as used in CLI arguments and serialized documents.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Windows => "windows",
            Self::Linux => "linux",
            Self::Macos => "macos",
            Self::Android => "android",
            Self::Ios => "ios",
            Self::Web => "web",
            Self::Unknown => "unknown",
        }
    }

    /// Status of every [`Capability`] on this platform.
    #[must_use]
    pub fn capabilities(self) -> PlatformCapabilities {
        PlatformCapabilities {
            platform: self,
            capabilities: Capability::ALL
                .into_iter()
                .map(|capability| self.capability_status(capability))
                .collect(),
        }
    }

    /// Checks that the engine implements `capability` on this platform.
    ///
    /// # Errors
    ///
    /// [`UnsupportedCapability`] with the platform's limitation when the engine has
    /// no implementation of `capability` for this platform.
    pub fn require(self, capability: Capability) -> Result<(), UnsupportedCapability> {
        let status = self.capability_status(capability);
        if status.implemented {
            Ok(())
        } else {
            Err(UnsupportedCapability {
                platform: self,
                capability,
                reason: status.limitation,
            })
        }
    }

    fn capability_status(self, capability: Capability) -> CapabilityStatus {
        let implemented = matches!(self, Self::Windows | Self::Linux | Self::Macos);
        let limitation = if implemented {
            match capability {
                Capability::DesktopWindow => {
                    "Requires a graphical session and compatible GPU driver"
                }
                Capability::NativeAudio => "Requires an available native audio device",
                Capability::Gamepad => {
                    "Requires an attached supported controller and OS permissions"
                }
                Capability::NativePackaging => {
                    "Host-native directory packages; no cross-build, installer, signing or store submission"
                }
                Capability::CpuProfiling => {
                    "CPU stage wall time only; no GPU timestamps or per-system attribution"
                }
            }
        } else {
            match self {
                Self::Android | Self::Ios => {
                    "Mobile application host, lifecycle integration and SDK packaging are not implemented"
                }
                Self::Web => {
                    "Browser application host and browser device adapters are not implemented"
                }
                _ => {
                    "No engine host implementation for this target; console SDK integration is not available"
                }
            }
        };
        CapabilityStatus {
            capability,
            implemented,
            limitation: limitation.to_owned(),
        }
    }
}

impl FromStr for HostPlatform {
    type Err = String;
    fn from_str(name: &str) -> Result<Self, Self::Err> {
        Self::ALL.into_iter().find(|platform| platform.name() == name)
            .ok_or_else(|| format!("Unknown platform {name:?}; expected windows, linux, macos, android, ios, web or unknown"))
    }
}

/// Engine code path whose availability depends on the host platform.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Capability {
    /// Native desktop window with a GPU surface.
    DesktopWindow,
    /// Native audio output.
    NativeAudio,
    /// Gamepad input.
    Gamepad,
    /// Host-native directory packaging of a project.
    NativePackaging,
    /// CPU stage timing.
    CpuProfiling,
}

impl Capability {
    /// Every capability, in declaration order.
    pub const ALL: [Self; 5] = [
        Self::DesktopWindow,
        Self::NativeAudio,
        Self::Gamepad,
        Self::NativePackaging,
        Self::CpuProfiling,
    ];
}

/// Whether one capability is implemented on a platform, and its limits.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CapabilityStatus {
    /// The capability described.
    pub capability: Capability,
    /// Whether the engine has a code path for it on this platform.
    pub implemented: bool,
    /// What the code path still needs at run time, or why it is missing.
    pub limitation: String,
}

/// Capability report for one platform.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlatformCapabilities {
    /// The platform reported on.
    pub platform: HostPlatform,
    /// One status per [`Capability::ALL`] entry, in that order.
    pub capabilities: Vec<CapabilityStatus>,
}

/// Error returned when a capability is not implemented on a platform.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnsupportedCapability {
    /// The platform that lacks the capability.
    pub platform: HostPlatform,
    /// The capability that was required.
    pub capability: Capability,
    /// Why the capability is unavailable.
    pub reason: String,
}

impl fmt::Display for UnsupportedCapability {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{:?} is unavailable on {}: {}",
            self.capability,
            self.platform.name(),
            self.reason
        )
    }
}
impl Error for UnsupportedCapability {}

/// The packaging host is recorded explicitly. It does not establish the ABI of
/// an arbitrary executable supplied by a caller of the packaging library.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PackageHost {
    /// Version of this record's serialized layout.
    pub schema: u32,
    /// Platform the package was built on and for.
    pub platform: HostPlatform,
    /// CPU architecture (`std::env::consts::ARCH`).
    pub architecture: String,
    /// File name of the packaged runtime executable.
    pub runtime_filename: String,
    /// File name of the packaged launcher script.
    pub launcher_filename: String,
}

impl PackageHost {
    /// Describes the packaging host this crate was compiled for.
    ///
    /// # Errors
    ///
    /// [`UnsupportedCapability`] when the current platform does not implement
    /// [`Capability::NativePackaging`] (every non-desktop platform).
    ///
    /// ```
    /// use engine_platform::{HostPlatform, PackageHost};
    ///
    /// match PackageHost::current() {
    ///     Ok(host) => assert_eq!(host.platform, HostPlatform::current()),
    ///     Err(unsupported) => assert!(!unsupported.reason.is_empty()),
    /// }
    /// ```
    pub fn current() -> Result<Self, UnsupportedCapability> {
        let platform = HostPlatform::current();
        platform.require(Capability::NativePackaging)?;
        let windows = platform == HostPlatform::Windows;
        Ok(Self {
            schema: 1,
            platform,
            architecture: std::env::consts::ARCH.into(),
            runtime_filename: if windows { "runtime.exe" } else { "runtime" }.into(),
            launcher_filename: if windows { "run.cmd" } else { "run.sh" }.into(),
        })
    }
}
