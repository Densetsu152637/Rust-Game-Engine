//! Which HLSL compiler wgpu's DX12 backend uses, and when to change it.
//!
//! DXC (`dxcompiler.dll`) compiles the engine's shaders many times faster than FXC,
//! but wgpu does not fall back by itself when it is told to use DXC: a file that does
//! not load drops the whole DX12 backend, and adapters without shader model 6 are not
//! listed. This module names the file (only the one beside the running executable,
//! never one from the search path) and decides whether DXC took away an adapter that
//! FXC would have used. [`crate::GpuContext::open_with`] applies the decision.
//! `docs/decisions/dx12-shader-compiler.md` records why.

use std::fmt;
use std::path::Path;

/// File name of the DXC library, looked up beside the running executable.
pub const DXC_FILE: &str = "dxcompiler.dll";

/// The HLSL compiler of a DX12 device.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Dx12ShaderCompiler {
    /// Microsoft's DirectX Shader Compiler, loaded from this absolute path beside
    /// the running executable.
    Dxc(String),
    /// The `d3dcompiler_47.dll` of Windows, and why it was chosen.
    Fxc(FxcReason),
}

/// Why FXC compiles the DX12 shaders.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum FxcReason {
    /// There is no [`DXC_FILE`] beside the running executable.
    NotShipped,
    /// The path of the running executable is unknown, relative or not Unicode, so no
    /// absolute path of the library can be given to wgpu.
    PathUnusable,
    /// The library is there, but it did not load or did not lead to the adapter that
    /// FXC gives.
    DxcRejected,
}

impl fmt::Display for Dx12ShaderCompiler {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Dxc(_) => "DXC (dxcompiler.dll beside the executable)",
            Self::Fxc(FxcReason::NotShipped) => {
                "FXC (no dxcompiler.dll beside the executable; the first frame takes much longer)"
            }
            Self::Fxc(FxcReason::PathUnusable) => {
                "FXC (the executable has no usable absolute path; the first frame takes much \
                 longer)"
            }
            Self::Fxc(FxcReason::DxcRejected) => {
                "FXC (dxcompiler.dll did not load or does not support this adapter; the first \
                 frame takes much longer)"
            }
        })
    }
}

impl Dx12ShaderCompiler {
    /// DXC when [`DXC_FILE`] is beside the running executable, else FXC. Whether the
    /// file loads is only known once an instance was made with it.
    pub(crate) fn for_process() -> Self {
        if !cfg!(windows) {
            return Self::Fxc(FxcReason::NotShipped);
        }
        match std::env::current_exe() {
            Ok(executable) => Self::beside(&executable),
            Err(_) => Self::Fxc(FxcReason::PathUnusable),
        }
    }

    fn beside(executable: &Path) -> Self {
        // A relative path would be resolved against the working directory or the DLL
        // search path, which other programs can write to.
        if !executable.is_absolute() {
            return Self::Fxc(FxcReason::PathUnusable);
        }
        let library = executable.with_file_name(DXC_FILE);
        if !library.is_file() {
            return Self::Fxc(FxcReason::NotShipped);
        }
        match library.to_str() {
            Some(path) => Self::Dxc(path.to_owned()),
            None => Self::Fxc(FxcReason::PathUnusable),
        }
    }

    /// The wgpu setting. Never `Auto`, which loads `dxcompiler.dll` by its bare name.
    pub(crate) fn to_wgpu(&self) -> wgpu::Dx12Compiler {
        match self {
            Self::Dxc(path) => wgpu::Dx12Compiler::DynamicDxc {
                dxc_path: path.clone(),
            },
            Self::Fxc(_) => wgpu::Dx12Compiler::Fxc,
        }
    }
}

/// Call `open` with `first`. When that is DXC and `open` fails, or `keep` refuses what it
/// returned, drop the result and call `open` again with FXC. Returns the opened value
/// with the compiler it was opened with; `keep` is not asked about FXC.
///
/// # Errors
/// The error of the last call of `open`.
pub(crate) async fn try_compilers<T, E>(
    first: Dx12ShaderCompiler,
    open: impl AsyncFn(&Dx12ShaderCompiler) -> Result<T, E>,
    keep: impl AsyncFn(&T) -> bool,
) -> Result<(T, Dx12ShaderCompiler), E> {
    let mut compiler = first;
    if matches!(compiler, Dx12ShaderCompiler::Dxc(_)) {
        if let Ok(opened) = open(&compiler).await
            && keep(&opened).await
        {
            return Ok((opened, compiler));
        }
        // The first device and surface are dropped here, before the second is made.
        compiler = Dx12ShaderCompiler::Fxc(FxcReason::DxcRejected);
    }
    let opened = open(&compiler).await?;
    Ok((opened, compiler))
}

/// The parts of an adapter that decide wgpu's choice.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Candidate {
    pub backend: wgpu::Backend,
    pub device_type: wgpu::DeviceType,
}

impl From<&wgpu::AdapterInfo> for Candidate {
    fn from(info: &wgpu::AdapterInfo) -> Self {
        Self {
            backend: info.backend,
            device_type: info.device_type,
        }
    }
}

/// wgpu-core's order of adapters for `preference` (`Instance::request_adapter`, 30.0.1);
/// 0 is taken first. wgpu sorts stably, and lists Vulkan and Metal before DX12 and DX12
/// before OpenGL.
fn rank(kind: wgpu::DeviceType, preference: wgpu::PowerPreference) -> u8 {
    use wgpu::{DeviceType, PowerPreference};
    let integrated_first = match preference {
        PowerPreference::None => return 0,
        PowerPreference::LowPower => true,
        PowerPreference::HighPerformance => false,
    };
    match kind {
        DeviceType::DiscreteGpu => u8::from(integrated_first),
        DeviceType::IntegratedGpu => u8::from(!integrated_first),
        DeviceType::Other => 2,
        DeviceType::VirtualGpu => 3,
        DeviceType::Cpu => 4,
    }
}

/// Whether wgpu could have taken a DX12 adapter of type `other` instead of `chosen`.
fn could_beat(
    other: wgpu::DeviceType,
    chosen: Candidate,
    preference: wgpu::PowerPreference,
) -> bool {
    let (other, best) = (
        rank(other, preference),
        rank(chosen.device_type, preference),
    );
    match chosen.backend {
        // Listed before DX12, so it also wins a tie.
        wgpu::Backend::Vulkan | wgpu::Backend::Metal => other < best,
        _ => other <= best,
    }
}

/// Whether no DX12 adapter at all could replace `chosen`, so that the adapters need not
/// be listed again. This is the normal case: a Vulkan driver for the preferred GPU.
pub(crate) fn is_final(chosen: Candidate, preference: wgpu::PowerPreference) -> bool {
    chosen.backend != wgpu::Backend::Dx12
        && [
            wgpu::DeviceType::DiscreteGpu,
            wgpu::DeviceType::IntegratedGpu,
        ]
        .into_iter()
        .all(|kind| !could_beat(kind, chosen, preference))
}

/// Whether DXC hid a DX12 adapter that wgpu could have taken instead of `chosen`: one
/// that is in `fxc`, the DX12 adapters listed with FXC, but not in `dxc`.
pub(crate) fn dxc_changes_choice(
    chosen: Candidate,
    fxc: &[wgpu::AdapterInfo],
    dxc: &[wgpu::AdapterInfo],
    preference: wgpu::PowerPreference,
) -> bool {
    let mut listed: Vec<&wgpu::AdapterInfo> = dxc.iter().collect();
    fxc.iter().any(|adapter| {
        // Two equal cards need two entries, so each entry matches once.
        match listed.iter().position(|other| *other == adapter) {
            Some(index) => {
                listed.swap_remove(index);
                false
            }
            None => could_beat(adapter.device_type, chosen, preference),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;
    use wgpu::{Backend, DeviceType, PowerPreference};

    type Log = Rc<RefCell<Vec<String>>>;

    /// Stands for the device and surface that `open` makes; logs when it is dropped.
    struct Opened(&'static str, Log);

    impl Drop for Opened {
        fn drop(&mut self) {
            self.1.borrow_mut().push(format!("drop {}", self.0));
        }
    }

    /// What each step of [`try_compilers`] does in a test.
    struct Machine {
        dxc_opens: bool,
        dxc_kept: bool,
        fxc_opens: bool,
    }

    impl Machine {
        /// The compiler that was opened (or the error), and the steps up to then.
        fn start(
            &self,
            first: Dx12ShaderCompiler,
        ) -> (Result<Dx12ShaderCompiler, &'static str>, Vec<String>) {
            let log = Log::default();
            let result = pollster::block_on(try_compilers(
                first,
                async |compiler: &Dx12ShaderCompiler| {
                    let (name, opens, error) = match compiler {
                        Dx12ShaderCompiler::Dxc(_) => ("dxc", self.dxc_opens, "dxc failed"),
                        Dx12ShaderCompiler::Fxc(_) => ("fxc", self.fxc_opens, "fxc failed"),
                    };
                    log.borrow_mut().push(format!("open {name}"));
                    if opens {
                        Ok(Opened(name, log.clone()))
                    } else {
                        Err(error)
                    }
                },
                async |opened: &Opened| {
                    log.borrow_mut().push(format!("check {}", opened.0));
                    self.dxc_kept
                },
            ));
            let steps = log.borrow().clone();
            (result.map(|(_, compiler)| compiler), steps)
        }
    }

    fn dxc() -> Dx12ShaderCompiler {
        Dx12ShaderCompiler::Dxc("C:/game/dxcompiler.dll".into())
    }

    const REJECTED: Dx12ShaderCompiler = Dx12ShaderCompiler::Fxc(FxcReason::DxcRejected);

    #[test]
    fn dxc_that_opens_and_is_kept_is_the_only_attempt() {
        let machine = Machine {
            dxc_opens: true,
            dxc_kept: true,
            fxc_opens: true,
        };
        let (result, steps) = machine.start(dxc());
        assert_eq!(result, Ok(dxc()));
        assert_eq!(steps, ["open dxc", "check dxc"]);
    }

    #[test]
    fn fxc_is_tried_after_dxc_fails_to_open() {
        let machine = Machine {
            dxc_opens: false,
            dxc_kept: true,
            fxc_opens: true,
        };
        let (result, steps) = machine.start(dxc());
        assert_eq!(result, Ok(REJECTED));
        assert_eq!(steps, ["open dxc", "open fxc"]);
    }

    #[test]
    fn a_refused_dxc_device_is_dropped_before_fxc_opens() {
        let machine = Machine {
            dxc_opens: true,
            dxc_kept: false,
            fxc_opens: true,
        };
        let (result, steps) = machine.start(dxc());
        assert_eq!(result, Ok(REJECTED));
        assert_eq!(steps, ["open dxc", "check dxc", "drop dxc", "open fxc"]);
    }

    #[test]
    fn the_last_error_is_returned_when_both_compilers_fail() {
        let machine = Machine {
            dxc_opens: false,
            dxc_kept: true,
            fxc_opens: false,
        };
        let (result, steps) = machine.start(dxc());
        assert_eq!(result, Err("fxc failed"));
        assert_eq!(steps, ["open dxc", "open fxc"]);
    }

    #[test]
    fn fxc_as_the_first_choice_is_the_only_attempt_and_keeps_its_reason() {
        let first = Dx12ShaderCompiler::Fxc(FxcReason::NotShipped);
        let mut machine = Machine {
            dxc_opens: true,
            dxc_kept: false,
            fxc_opens: true,
        };
        let (result, steps) = machine.start(first.clone());
        assert_eq!(result, Ok(first.clone()));
        assert_eq!(steps, ["open fxc"]);
        machine.fxc_opens = false;
        let (result, steps) = machine.start(first);
        assert_eq!(result, Err("fxc failed"));
        assert_eq!(steps, ["open fxc"]);
    }

    /// A new directory under the system's temporary directory, removed on drop.
    struct Folder(std::path::PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let path =
                std::env::temp_dir().join(format!("engine-dx12-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn info(name: &str, device_type: DeviceType) -> wgpu::AdapterInfo {
        wgpu::AdapterInfo {
            name: name.into(),
            vendor: 1,
            device: 2,
            device_type,
            device_pci_bus_id: String::new(),
            driver: String::new(),
            driver_info: String::new(),
            backend: Backend::Dx12,
            subgroup_min_size: 4,
            subgroup_max_size: 128,
            transient_saves_memory: Some(false),
            limit_bucket: None,
        }
    }

    fn chosen(backend: Backend, device_type: DeviceType) -> Candidate {
        Candidate {
            backend,
            device_type,
        }
    }

    #[test]
    fn the_library_beside_the_executable_is_used_by_absolute_path() {
        let folder = Folder::new("beside");
        let executable = folder.0.join("runtime.exe");
        assert_eq!(
            Dx12ShaderCompiler::beside(&executable),
            Dx12ShaderCompiler::Fxc(FxcReason::NotShipped)
        );
        let library = folder.0.join(DXC_FILE);
        std::fs::write(&library, "fake").unwrap();
        let compiler = Dx12ShaderCompiler::beside(&executable);
        let path = library.to_str().unwrap();
        assert_eq!(compiler, Dx12ShaderCompiler::Dxc(path.to_owned()));
        let wgpu::Dx12Compiler::DynamicDxc { dxc_path } = compiler.to_wgpu() else {
            panic!("DXC maps to DynamicDxc");
        };
        assert!(Path::new(&dxc_path).is_absolute());
        assert_eq!(dxc_path, path);
    }

    #[test]
    fn relative_executables_and_directories_never_select_dxc() {
        assert_eq!(
            Dx12ShaderCompiler::beside(Path::new("runtime.exe")),
            Dx12ShaderCompiler::Fxc(FxcReason::PathUnusable)
        );
        let folder = Folder::new("directory");
        std::fs::create_dir(folder.0.join(DXC_FILE)).unwrap();
        assert_eq!(
            Dx12ShaderCompiler::beside(&folder.0.join("runtime.exe")),
            Dx12ShaderCompiler::Fxc(FxcReason::NotShipped)
        );
    }

    #[test]
    fn fxc_is_named_explicitly_and_reports_its_reason() {
        for reason in [
            FxcReason::NotShipped,
            FxcReason::PathUnusable,
            FxcReason::DxcRejected,
        ] {
            let compiler = Dx12ShaderCompiler::Fxc(reason);
            assert!(matches!(compiler.to_wgpu(), wgpu::Dx12Compiler::Fxc));
            assert!(compiler.to_string().starts_with("FXC ("), "{compiler}");
        }
        let path = "C:\\Users\\someone\\dxcompiler.dll".to_owned();
        let text = Dx12ShaderCompiler::Dxc(path).to_string();
        assert!(text.starts_with("DXC (") && !text.contains("someone"));
    }

    #[test]
    fn a_vulkan_adapter_of_the_preferred_type_needs_no_second_listing() {
        use DeviceType::{Cpu, DiscreteGpu, IntegratedGpu};
        let high = PowerPreference::HighPerformance;
        let low = PowerPreference::LowPower;
        assert!(is_final(chosen(Backend::Vulkan, DiscreteGpu), high));
        assert!(!is_final(chosen(Backend::Vulkan, IntegratedGpu), high));
        assert!(!is_final(chosen(Backend::Vulkan, Cpu), high));
        assert!(is_final(chosen(Backend::Vulkan, IntegratedGpu), low));
        assert!(!is_final(chosen(Backend::Vulkan, DiscreteGpu), low));
        assert!(is_final(
            chosen(Backend::Vulkan, Cpu),
            PowerPreference::None
        ));
        assert!(!is_final(chosen(Backend::Dx12, DiscreteGpu), high));
        assert!(!is_final(chosen(Backend::Gl, DiscreteGpu), high));
    }

    #[test]
    fn dxc_is_kept_when_it_lists_every_adapter_that_matters() {
        let high = PowerPreference::HighPerformance;
        let card = info("card", DeviceType::DiscreteGpu);
        let old = info("old", DeviceType::IntegratedGpu);
        let warp = info("warp", DeviceType::Cpu);
        let dx12 = chosen(Backend::Dx12, DeviceType::DiscreteGpu);
        let all = [card.clone(), old, warp.clone()];
        assert!(!dxc_changes_choice(dx12, &all, &all, high));
        // The hidden adapter ranks below the chosen one.
        assert!(!dxc_changes_choice(dx12, &all, &[card, warp], high));
        // No DX12 at all, with either compiler.
        assert!(!dxc_changes_choice(dx12, &[], &[], high));
    }

    #[test]
    fn dxc_is_dropped_when_it_hides_an_adapter_that_would_have_been_taken() {
        let high = PowerPreference::HighPerformance;
        let card = info("card", DeviceType::DiscreteGpu);
        let warp = info("warp", DeviceType::Cpu);
        let all = [card.clone(), warp.clone()];
        // Only the software adapter is left: a card limited to shader model 5.1.
        let software = chosen(Backend::Dx12, DeviceType::Cpu);
        assert!(dxc_changes_choice(software, &all, &[warp], high));
        // The library did not load, so DX12 is gone and Vulkan's integrated GPU won.
        let integrated = chosen(Backend::Vulkan, DeviceType::IntegratedGpu);
        assert!(dxc_changes_choice(integrated, &all, &[], high));
        // The same, but nothing on DX12 was better.
        let weak = [info("weak", DeviceType::IntegratedGpu)];
        assert!(!dxc_changes_choice(integrated, &weak, &[], high));
        // One of two equal cards is hidden.
        let dx12 = chosen(Backend::Dx12, DeviceType::DiscreteGpu);
        let pair = [card.clone(), card.clone()];
        assert!(dxc_changes_choice(dx12, &pair, &[card], high));
    }
}
