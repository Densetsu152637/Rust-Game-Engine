//! Selection of the graphics API wgpu runs on.

use engine_render::RenderError;
use std::fmt;
use std::str::FromStr;

/// Environment variable that selects the wgpu graphics API for hosts that
/// honour it (`primary|vulkan|dx12|metal|gl|all`; `wgpu` and `auto` mean primary).
pub const BACKEND_ENV_VAR: &str = "ENGINE_RENDER_BACKEND";

/// Which graphics APIs wgpu may use for adapter selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum WgpuBackends {
    /// Vulkan, DX12 or Metal, whichever the platform offers (wgpu's default
    /// preference; `WGPU_BACKEND` may override it).
    #[default]
    Primary,
    /// Vulkan only.
    Vulkan,
    /// Direct3D 12 only.
    Dx12,
    /// Metal only.
    Metal,
    /// OpenGL (ES), compiled in through wgpu's `gles` feature. May find no
    /// adapter on machines without a GL driver (an `Unavailable` error).
    Gl,
    /// Every API compiled into wgpu, including OpenGL.
    All,
}

impl WgpuBackends {
    /// Every selection, in declaration order.
    pub const ALL: [WgpuBackends; 6] = [
        Self::Primary,
        Self::Vulkan,
        Self::Dx12,
        Self::Metal,
        Self::Gl,
        Self::All,
    ];

    /// Name accepted by `FromStr` and printed by `Display`.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Primary => "primary",
            Self::Vulkan => "vulkan",
            Self::Dx12 => "dx12",
            Self::Metal => "metal",
            Self::Gl => "gl",
            Self::All => "all",
        }
    }

    /// Read [`BACKEND_ENV_VAR`]. `Ok(None)` when unset or blank; an unrecognized
    /// value is an error listing the accepted spellings.
    ///
    /// # Errors
    /// [`RenderError::Unavailable`] for a value that is not unicode or names no API.
    pub fn from_env() -> Result<Option<Self>, RenderError> {
        match std::env::var(BACKEND_ENV_VAR) {
            Ok(value) => Self::from_env_value(Some(&value)),
            Err(std::env::VarError::NotPresent) => Ok(None),
            Err(std::env::VarError::NotUnicode(_)) => Err(RenderError::Unavailable(format!(
                "{BACKEND_ENV_VAR} is not valid unicode"
            ))),
        }
    }

    /// Pure form of [`Self::from_env`] taking the variable's content.
    ///
    /// # Errors
    /// [`RenderError::Unavailable`] for a value that names no graphics API.
    pub fn from_env_value(value: Option<&str>) -> Result<Option<Self>, RenderError> {
        match value.map(str::trim) {
            None | Some("") => Ok(None),
            Some(text) => text.parse().map(Some).map_err(|_| {
                RenderError::Unavailable(format!(
                    "{BACKEND_ENV_VAR}={text:?} is not a valid graphics API; expected \
                     primary, vulkan, dx12, metal, gl or all (wgpu and auto mean primary)"
                ))
            }),
        }
    }

    /// The wgpu backend set for this selection.
    pub fn to_wgpu(self) -> wgpu::Backends {
        match self {
            Self::Primary => wgpu::Backends::PRIMARY,
            Self::Vulkan => wgpu::Backends::VULKAN,
            Self::Dx12 => wgpu::Backends::DX12,
            Self::Metal => wgpu::Backends::METAL,
            Self::Gl => wgpu::Backends::GL,
            Self::All => wgpu::Backends::all(),
        }
    }
}

impl fmt::Display for WgpuBackends {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

impl FromStr for WgpuBackends {
    type Err = RenderError;

    fn from_str(text: &str) -> Result<Self, RenderError> {
        match text.trim().to_ascii_lowercase().as_str() {
            "primary" | "default" | "wgpu" | "auto" => Ok(Self::Primary),
            "vulkan" | "vk" => Ok(Self::Vulkan),
            "dx12" | "d3d12" | "directx12" => Ok(Self::Dx12),
            "metal" => Ok(Self::Metal),
            "gl" | "gles" | "opengl" => Ok(Self::Gl),
            "all" => Ok(Self::All),
            other => Err(RenderError::Unavailable(format!(
                "unknown wgpu backend {other:?}; expected primary, vulkan, dx12, metal, gl or all"
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_names_aliases_and_rejects_unknowns() {
        assert_eq!(
            "Vulkan".parse::<WgpuBackends>().unwrap(),
            WgpuBackends::Vulkan
        );
        assert_eq!(
            " d3d12 ".parse::<WgpuBackends>().unwrap(),
            WgpuBackends::Dx12
        );
        assert_eq!("GLES".parse::<WgpuBackends>().unwrap(), WgpuBackends::Gl);
        assert_eq!(
            "default".parse::<WgpuBackends>().unwrap(),
            WgpuBackends::Primary
        );
        let error = "directdraw"
            .parse::<WgpuBackends>()
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("primary, vulkan, dx12, metal, gl or all"),
            "{error}"
        );
    }

    #[test]
    fn environment_values_select_an_api_or_name_the_accepted_ones() {
        assert_eq!(WgpuBackends::from_env_value(None).unwrap(), None);
        assert_eq!(WgpuBackends::from_env_value(Some("  ")).unwrap(), None);
        assert_eq!(
            WgpuBackends::from_env_value(Some("DX12")).unwrap(),
            Some(WgpuBackends::Dx12)
        );
        assert_eq!(
            WgpuBackends::from_env_value(Some("wgpu")).unwrap(),
            Some(WgpuBackends::Primary)
        );
        assert_eq!(
            WgpuBackends::from_env_value(Some("auto")).unwrap(),
            Some(WgpuBackends::Primary)
        );
        let error = WgpuBackends::from_env_value(Some("glide"))
            .unwrap_err()
            .to_string();
        assert!(error.contains("ENGINE_RENDER_BACKEND"), "{error}");
        assert!(
            error.contains("primary, vulkan, dx12, metal, gl or all"),
            "{error}"
        );
    }

    #[test]
    fn display_round_trips_through_parse() {
        for backends in WgpuBackends::ALL {
            assert_eq!(
                backends.to_string().parse::<WgpuBackends>().unwrap(),
                backends
            );
        }
    }

    #[test]
    fn maps_onto_wgpu_backend_sets() {
        assert_eq!(WgpuBackends::default(), WgpuBackends::Primary);
        assert_eq!(WgpuBackends::Vulkan.to_wgpu(), wgpu::Backends::VULKAN);
        assert_eq!(WgpuBackends::Dx12.to_wgpu(), wgpu::Backends::DX12);
        assert_eq!(WgpuBackends::Metal.to_wgpu(), wgpu::Backends::METAL);
        assert_eq!(WgpuBackends::Gl.to_wgpu(), wgpu::Backends::GL);
        assert!(
            WgpuBackends::Primary
                .to_wgpu()
                .contains(wgpu::Backends::VULKAN)
        );
        assert!(!WgpuBackends::Primary.to_wgpu().contains(wgpu::Backends::GL));
        assert_eq!(WgpuBackends::All.to_wgpu(), wgpu::Backends::all());
    }
}
