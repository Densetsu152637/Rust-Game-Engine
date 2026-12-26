//! The shared native GPU context and the options that create it.

use crate::backends::WgpuBackends;
use crate::dx12_compiler::{self, Dx12ShaderCompiler, FxcReason};
use crate::error::GpuError;
use crate::requirements::{ComposedDevice, DeviceFeatureReport, GpuRequirements};
use std::sync::{Arc, Mutex, Once};

/// How a backend finds its adapter and device.
#[derive(Clone, Debug)]
pub struct WgpuOptions {
    /// Which wgpu graphics APIs may be used.
    pub backends: WgpuBackends,
    /// Which adapter to prefer when several exist.
    pub power_preference: wgpu::PowerPreference,
    /// Feature/limit requests of every contributing crate, merged at device
    /// creation ([`GpuRequirements::compose`]).
    pub requirements: GpuRequirements,
    /// Frames the CPU may run ahead of the GPU (`1..=8`); also the surface's
    /// desired maximum frame latency.
    pub frames_in_flight: u32,
}

impl Default for WgpuOptions {
    fn default() -> Self {
        Self {
            backends: WgpuBackends::default(),
            power_preference: wgpu::PowerPreference::HighPerformance,
            requirements: GpuRequirements::default(),
            frames_in_flight: 2,
        }
    }
}

/// One recorded GPU failure.
#[derive(Clone, Debug)]
pub(crate) struct GpuFailure {
    pub lost: bool,
    pub message: String,
}

const MAX_RECORDED_FAILURES: usize = 16;

/// Public native device access. Resources created here belong to this device;
/// they are never transferred across independent dynamic-library Rust ABIs.
///
/// The context is a bundle of cheap handles: cloning it shares the same
/// instance, adapter, device, queue and sticky error log, so a renderer and a
/// [`crate::WgpuBackend`] can drive one device.
#[must_use]
#[derive(Clone)]
pub struct GpuContext {
    /// Instance the adapter came from.
    pub instance: wgpu::Instance,
    /// Adapter the device was created on.
    pub adapter: wgpu::Adapter,
    /// The logical device.
    pub device: wgpu::Device,
    /// Submission queue of `device`.
    pub queue: wgpu::Queue,
    errors: Arc<Mutex<Vec<GpuFailure>>>,
    features: Arc<DeviceFeatureReport>,
    lost_listeners: Arc<Mutex<Vec<LostListener>>>,
    dx12_compiler: Option<Dx12ShaderCompiler>,
}

/// Called with the loss message when the device is lost.
type LostListener = Box<dyn Fn(&str) + Send + Sync>;

impl GpuContext {
    /// Instance over the primary graphics APIs (Vulkan, DX12, Metal).
    pub fn instance() -> wgpu::Instance {
        Self::instance_with(WgpuBackends::default())
    }

    /// Instance restricted to `backends`. A [`WgpuBackends::Primary`] request
    /// (the default) still honours wgpu's own `WGPU_BACKEND` override.
    ///
    /// DX12 compiles shaders with FXC, which every machine has but which is slow: the
    /// built-in pipelines can take more than half a minute. [`Self::open_with`] uses
    /// DXC when it is shipped with the program.
    pub fn instance_with(backends: WgpuBackends) -> wgpu::Instance {
        new_instance(
            effective_backends(backends),
            &Dx12ShaderCompiler::Fxc(FxcReason::NotShipped),
        )
    }

    /// Open a device with the best DX12 shader compiler of this machine. `open` makes
    /// the surface (if any), the adapter and the device from the instance it is given
    /// and may return more with them; it must not configure the surface.
    ///
    /// Without DX12 among the backends, or without [`crate::DXC_FILE`] beside the
    /// running executable, `open` runs once. With the library, `open` first gets an
    /// instance that uses DXC. When that fails, or when DXC hides an adapter that wgpu
    /// could have chosen with FXC, everything `open` returned is dropped and it runs
    /// again on an instance that uses FXC. So the adapter is the one FXC gives, and a
    /// library that cannot be used never stops a machine from starting.
    ///
    /// [`Self::dx12_compiler`] tells the result, which is also logged the first time a
    /// process opens a DX12 device.
    ///
    /// # Errors
    /// The error of the last call of `open`.
    pub async fn open_with<T, E>(
        options: &WgpuOptions,
        open: impl AsyncFn(wgpu::Instance) -> Result<(Self, T), E>,
    ) -> Result<(Self, T), E> {
        let backends = effective_backends(options.backends);
        let first = if backends.contains(wgpu::Backends::DX12) {
            Dx12ShaderCompiler::for_process()
        } else {
            Dx12ShaderCompiler::Fxc(FxcReason::NotShipped)
        };
        let ((gpu, rest), compiler) = dx12_compiler::try_compilers(
            first,
            async |compiler: &Dx12ShaderCompiler| open(new_instance(backends, compiler)).await,
            async |opened: &(Self, T)| opened.0.keeps_dxc(options.power_preference).await,
        )
        .await?;
        Ok((gpu.opened_with(compiler), rest))
    }

    /// Whether this device, opened with DXC, is on the adapter that FXC would give.
    async fn keeps_dxc(&self, preference: wgpu::PowerPreference) -> bool {
        let chosen = (&self.adapter.get_info()).into();
        if dx12_compiler::is_final(chosen, preference) {
            return true;
        }
        let fxc = new_instance(
            wgpu::Backends::DX12,
            &Dx12ShaderCompiler::Fxc(FxcReason::NotShipped),
        );
        let fxc = dx12_adapters(&fxc).await;
        let dxc = dx12_adapters(&self.instance).await;
        !dx12_compiler::dxc_changes_choice(chosen, &fxc, &dxc, preference)
    }

    /// Record and log `compiler` when the device runs on DX12.
    fn opened_with(mut self, compiler: Dx12ShaderCompiler) -> Self {
        static LOGGED: Once = Once::new();
        if self.adapter.get_info().backend == wgpu::Backend::Dx12 {
            LOGGED.call_once(|| tracing::info!(%compiler, "DX12 shader compiler"));
            self.dx12_compiler = Some(compiler);
        }
        self
    }

    /// The compiler of a DX12 device opened by [`Self::open_with`]; `None` on another
    /// graphics API and for a device made in another way.
    pub fn dx12_compiler(&self) -> Option<&Dx12ShaderCompiler> {
        self.dx12_compiler.as_ref()
    }

    /// A device with default options, compatible with `surface` if given.
    ///
    /// # Errors
    /// See [`Self::request_with_options`].
    pub async fn request(
        instance: wgpu::Instance,
        surface: Option<&wgpu::Surface<'_>>,
    ) -> Result<Self, GpuError> {
        Self::request_with_requirements(instance, surface, GpuRequirements::default()).await
    }

    /// A device meeting `requirements`, compatible with `surface` if given.
    ///
    /// # Errors
    /// See [`Self::request_with_options`].
    pub async fn request_with_requirements(
        instance: wgpu::Instance,
        surface: Option<&wgpu::Surface<'_>>,
        requirements: GpuRequirements,
    ) -> Result<Self, GpuError> {
        let options = WgpuOptions {
            requirements,
            ..Default::default()
        };
        Self::request_with_options(instance, surface, &options).await
    }

    /// Request an adapter and device honouring the power preference and the
    /// device requirements of `options`.
    ///
    /// # Errors
    /// [`GpuError::NoAdapter`], [`GpuError::Requirements`] or [`GpuError::DeviceRequest`].
    /// Software Vulkan probe builds also return [`GpuError::Faults`] if the
    /// selected device differs from the requested CPU adapter.
    pub async fn request_with_options(
        instance: wgpu::Instance,
        surface: Option<&wgpu::Surface<'_>>,
        options: &WgpuOptions,
    ) -> Result<Self, GpuError> {
        let adapter = Self::request_adapter(&instance, surface, options).await?;
        let mut composed = Self::compose_device(options, &adapter)?;
        // Probe only the default headless path. Explicit feature and limit
        // requests must always retain their normal validation and values.
        if let Some(expected) = software_probe_name()
            && surface.is_none()
            && options.backends == WgpuBackends::Vulkan
            && options.requirements.requests().is_empty()
        {
            let info = adapter.get_info();
            if info.backend != wgpu::Backend::Vulkan
                || info.device_type != wgpu::DeviceType::Cpu
                || info.name != expected
            {
                return Err(GpuError::Faults(format!(
                    "expected Vulkan CPU adapter {expected:?}, selected {info:?}"
                )));
            }
            composed.limits = composed.limits.or_worse_values_from(&adapter.limits());
            eprintln!("Software Vulkan requested limits: {:?}", composed.limits);
        }
        let (device, queue) = adapter
            .request_device(&composed.descriptor("engine desktop device"))
            .await
            .map_err(GpuError::DeviceRequest)?;
        let mut gpu = Self::from_device(instance, adapter, device, queue);
        gpu.features = Arc::new(composed.report);
        Ok(gpu)
    }

    /// The adapter [`Self::request_with_options`] would use.
    ///
    /// # Errors
    /// [`GpuError::NoAdapter`].
    pub async fn request_adapter(
        instance: &wgpu::Instance,
        surface: Option<&wgpu::Surface<'_>>,
        options: &WgpuOptions,
    ) -> Result<wgpu::Adapter, GpuError> {
        instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                compatible_surface: surface,
                power_preference: options.power_preference,
                force_fallback_adapter: false,
                apply_limit_buckets: false,
            })
            .await
            .map_err(GpuError::NoAdapter)
    }

    /// Merge `options.requirements` against `adapter`. Use
    /// [`ComposedDevice::descriptor`] when creating the device yourself (for
    /// example with vendor extensions), then [`Self::adopt`] it.
    ///
    /// # Errors
    /// [`GpuError::Requirements`].
    pub fn compose_device(
        options: &WgpuOptions,
        adapter: &wgpu::Adapter,
    ) -> Result<ComposedDevice, GpuError> {
        options
            .requirements
            .compose(adapter.features(), &adapter.limits())
            .map_err(GpuError::Requirements)
    }

    /// Wrap a device the caller created outside the engine (for example an
    /// OpenXR runtime's Vulkan device brought into wgpu through wgpu-hal's
    /// `from_raw` constructors in the caller's crate) after checking it
    /// against `requirements`: every required feature and limit must be
    /// enabled on `device`, and the report lists which optional features it
    /// has. This entry point is safe; any `unsafe` raw-handle wrapping stays in
    /// the caller. `device` and `queue` must come from `adapter`, which must
    /// come from `instance`.
    ///
    /// # Errors
    /// [`GpuError::AdoptedDevice`] when `device` lacks a required feature or limit.
    pub fn adopt(
        instance: wgpu::Instance,
        adapter: wgpu::Adapter,
        device: wgpu::Device,
        queue: wgpu::Queue,
        requirements: &GpuRequirements,
    ) -> Result<Self, GpuError> {
        let report = requirements
            .verify_device(device.features(), &device.limits())
            .map_err(GpuError::AdoptedDevice)?;
        let mut gpu = Self::from_device(instance, adapter, device, queue);
        gpu.features = Arc::new(report);
        Ok(gpu)
    }

    /// Which requested features the device enabled. Devices wrapped by
    /// [`Self::from_device`] report their features without requests.
    pub fn feature_report(&self) -> &DeviceFeatureReport {
        &self.features
    }

    /// Wrap a device created by the host from `adapter` (for example one with
    /// extra native extensions) and install the engine's error and device-loss
    /// recording. `device` and `queue` must come from `adapter`, which must come
    /// from `instance`.
    pub fn from_device(
        instance: wgpu::Instance,
        adapter: wgpu::Adapter,
        device: wgpu::Device,
        queue: wgpu::Queue,
    ) -> Self {
        let errors = Arc::new(Mutex::new(Vec::new()));
        let sink = errors.clone();
        // Validation errors of engine calls are caught per call by
        // `GpuContext::validated`, so they never reach this handler. What arrives
        // here is out-of-memory, internal errors, and validation errors of the
        // host's own direct use of the public `device` outside any scope (custom
        // native passes); those stay sticky, as `check_errors` documents.
        device.on_uncaptured_error(Arc::new(move |error| {
            if let Ok(mut errors) = sink.lock()
                && errors.len() < MAX_RECORDED_FAILURES
            {
                let kind = match error {
                    wgpu::Error::Validation { .. } => "validation",
                    wgpu::Error::OutOfMemory { .. } => "out of memory",
                    _ => "fault",
                };
                errors.push(GpuFailure {
                    lost: false,
                    message: format!("GPU {kind}: {error}"),
                });
            }
        }));
        let sink = errors.clone();
        let lost_listeners: Arc<Mutex<Vec<LostListener>>> = Arc::default();
        let listeners = lost_listeners.clone();
        device.set_device_lost_callback(move |reason, message| {
            if reason == wgpu::DeviceLostReason::Destroyed {
                return;
            }
            let message = format!("GPU device lost ({reason:?}): {message}");
            if let Ok(mut errors) = sink.lock()
                && errors.len() < MAX_RECORDED_FAILURES
            {
                errors.push(GpuFailure {
                    lost: true,
                    message: message.clone(),
                });
            }
            if let Ok(listeners) = listeners.lock() {
                for listener in listeners.iter() {
                    listener(&message);
                }
            }
        });
        let features = Arc::new(DeviceFeatureReport {
            requests: Vec::new(),
            device_features: device.features(),
            experimental_enabled: device
                .features()
                .intersects(wgpu::Features::all_experimental_mask()),
        });
        Self {
            instance,
            adapter,
            device,
            queue,
            errors,
            features,
            lost_listeners,
            dx12_compiler: None,
        }
    }

    /// Also notify `listener` when the device is lost (the engine records the
    /// loss for [`Self::check_errors`] either way). Lets subsystems that own
    /// device-derived state (for example `engine-render-rt`'s `RtDevice`)
    /// demote themselves. Destroying the device on purpose is not a loss.
    pub fn on_device_lost(&self, listener: impl Fn(&str) + Send + Sync + 'static) {
        if let Ok(mut listeners) = self.lost_listeners.lock() {
            listeners.push(Box::new(listener));
        }
    }

    /// A device without a surface, over the primary graphics APIs.
    ///
    /// # Errors
    /// See [`Self::request_with_options`].
    pub async fn headless() -> Result<Self, GpuError> {
        Self::open_headless(&WgpuOptions::default()).await
    }

    /// Blocking [`Self::request_with_options`] without a surface, on an instance from
    /// [`Self::open_with`].
    ///
    /// # Errors
    /// See [`Self::request_with_options`].
    pub fn headless_with_options(options: &WgpuOptions) -> Result<Self, GpuError> {
        pollster::block_on(Self::open_headless(options))
    }

    async fn open_headless(options: &WgpuOptions) -> Result<Self, GpuError> {
        let open = async |instance: wgpu::Instance| -> Result<_, GpuError> {
            let gpu = Self::request_with_options(instance, None, options).await?;
            Ok((gpu, ()))
        };
        Self::open_with(options, open).await.map(|(gpu, ())| gpu)
    }

    /// Run `body` inside a validation error scope. A validation error raised
    /// by the GPU calls inside is returned from this call as
    /// [`RenderError::Backend`] and never written to the sticky log, so one
    /// rejected resource cannot poison later calls. A failure returned by `body`
    /// itself wins over a captured one. The scope is a guard, so it is popped on
    /// every return path, including `?`.
    ///
    /// Out-of-memory and device loss are not captured here; they stay sticky and
    /// are reported by [`crate::error::check_gpu`].
    pub(crate) fn validated<T>(
        &self,
        body: impl FnOnce() -> engine_render::Result<T>,
    ) -> engine_render::Result<T> {
        let scope = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let result = body();
        let captured = pollster::block_on(scope.pop());
        let value = result?;
        match captured {
            Some(error) => Err(engine_render::RenderError::Backend(format!(
                "GPU validation: {error}"
            ))),
            None => Ok(value),
        }
    }

    /// The first recorded failure and whether it was a device loss.
    pub(crate) fn failure(&self) -> Option<(bool, String)> {
        let errors = self.errors.lock().ok()?;
        if errors.is_empty() {
            return None;
        }
        let lost = errors.iter().any(|failure| failure.lost);
        let message = errors
            .iter()
            .map(|failure| failure.message.as_str())
            .collect::<Vec<_>>()
            .join("; ");
        Some((lost, message))
    }

    /// Sticky device errors: device loss, out-of-memory, and validation errors of
    /// calls made directly on the public `device` outside a scope. Validation
    /// errors of the backend's own calls are scoped (see `Self::validated`) and
    /// never appear here. The caller can tear down and recreate the host.
    ///
    /// # Errors
    /// [`GpuError::Faults`] with every recorded failure, or [`GpuError::ErrorLogPoisoned`].
    pub fn check_errors(&self) -> Result<(), GpuError> {
        let errors = self.errors.lock().map_err(|_| GpuError::ErrorLogPoisoned)?;
        if !errors.is_empty() {
            return Err(GpuError::Faults(
                errors
                    .iter()
                    .map(|failure| failure.message.as_str())
                    .collect::<Vec<_>>()
                    .join("; "),
            ));
        }
        Ok(())
    }

    /// Block until the GPU finished all submitted work (at most 30 seconds).
    ///
    /// # Errors
    /// [`GpuError::Wait`] when waiting fails, else any error of [`Self::check_errors`].
    pub fn wait_idle(&self) -> Result<(), GpuError> {
        self.device
            .poll(wgpu::PollType::Wait {
                submission_index: None,
                timeout: Some(std::time::Duration::from_secs(30)),
            })
            .map_err(GpuError::Wait)?;
        self.check_errors()
    }
}

/// The wgpu backends of `backends`, with wgpu's own `WGPU_BACKEND` override for the
/// default selection.
fn effective_backends(backends: WgpuBackends) -> wgpu::Backends {
    let selected = backends.to_wgpu();
    if backends == WgpuBackends::Primary {
        selected.with_env()
    } else {
        selected
    }
}

fn software_probe_name() -> Option<String> {
    if cfg!(debug_assertions) && option_env!("ENGINE_BUILD_VULKAN_PROBES") == Some("1") {
        std::env::var("ENGINE_PARITY_DEVICE").ok()
    } else {
        None
    }
}

fn new_instance(backends: wgpu::Backends, compiler: &Dx12ShaderCompiler) -> wgpu::Instance {
    let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
    descriptor.backends = backends;
    // The pinned VROOOM ICD reports conformance major zero. Only the hosted
    // comparison builds this opt-in, and only its VROOOM process requests it.
    if backends == wgpu::Backends::VULKAN
        && software_probe_name().is_some_and(|name| name.starts_with("VROOOM ("))
    {
        descriptor.flags |= wgpu::InstanceFlags::ALLOW_UNDERLYING_NONCOMPLIANT_ADAPTER;
        eprintln!("VROOOM probe enabled noncompliant Vulkan adapter enumeration");
    }
    descriptor.backend_options.dx12.shader_compiler = compiler.to_wgpu();
    wgpu::Instance::new(descriptor)
}

/// The DX12 adapters `instance` lists; empty when its DX12 backend did not start.
async fn dx12_adapters(instance: &wgpu::Instance) -> Vec<wgpu::AdapterInfo> {
    instance
        .enumerate_adapters(wgpu::Backends::DX12)
        .await
        .iter()
        .map(wgpu::Adapter::get_info)
        .collect()
}
