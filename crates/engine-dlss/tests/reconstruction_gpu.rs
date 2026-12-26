#![cfg(ngx_available)]
use engine_dlss::{
    Error, Feature, Frame, Quality, RayReconstruction, ReconstructionFrame, SessionOptions,
    create_device_for_features,
};

#[test]
#[ignore = "requires NVIDIA Vulkan, official DLSSD runtime, NGX_RUNTIME_DIR and NGX_LOG_DIR"]
fn evaluates_real_ray_reconstruction() {
    let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
    descriptor.backends = wgpu::Backends::VULKAN;
    let instance = wgpu::Instance::new(descriptor);
    let adapter =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .expect("Vulkan adapter");
    let options = SessionOptions {
        project_id: "c8091997-e7fa-48f6-8ef7-bf2211936fb5".into(),
        runtime_dir: std::env::var_os("NGX_RUNTIME_DIR").unwrap().into(),
        log_dir: std::env::var_os("NGX_LOG_DIR").unwrap().into(),
        output_size: [1280, 720],
        quality: Quality::Quality,
    };
    let (device, queue) = create_device_for_features(
        &adapter,
        &wgpu::DeviceDescriptor::default(),
        &options,
        &[Feature::RayReconstruction],
    )
    .expect("RR-compatible device");
    reject_foreign_queue(&adapter, &device, options.clone());
    let mut session = RayReconstruction::new(&device, &queue, options).expect("DLSSD setup");
    eprintln!("RR initialized: {:?}", session.status());
    let identity = std::array::from_fn(|i| if i % 5 == 0 { 1. } else { 0. });
    let mut inputs = ReconstructionFrame {
        frame: Frame::default(),
        world_to_view: identity,
        view_to_clip: identity,
    };
    assert_eq!(session.last_reset(), None);
    for (reset, expected) in [(false, true), (false, false), (true, true)] {
        fill_scene(&session);
        inputs.frame.reset = reset;
        session.evaluate(inputs).expect("DLSSD evaluation");
        assert_eq!(session.last_reset(), Some(expected));
    }
    assert_eq!(session.status().evaluated_frames, 3);
    check_center(&session);
    session.inputs()[5].texture().destroy();
    assert!(matches!(
        session.evaluate(inputs),
        Err(Error::InvalidInput(_))
    ));
    assert_eq!(session.status().evaluated_frames, 3);
}

fn reject_foreign_queue(adapter: &wgpu::Adapter, device: &wgpu::Device, options: SessionOptions) {
    let (_other_device, other_queue) =
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
            .expect("second Vulkan device");
    let result = RayReconstruction::new(device, &other_queue, options);
    assert!(matches!(
        result,
        Err(Error::InvalidInput(msg)) if msg.contains("queue and device do not match")
    ));
}

fn fill_scene(session: &RayReconstruction) {
    let device = session.context().device();
    let mut encoder = device.create_command_encoder(&Default::default());
    let colors = [
        [0.75, 0.125, 0.25, 1.],
        [0.5, 0., 0., 0.],
        [0.; 4],
        [0.75, 0.125, 0.25, 1.],
        [0.04, 0.04, 0.04, 1.],
        [0., 0., 1., 0.5],
    ];
    for (view, [r, g, b, a]) in session.inputs().into_iter().zip(colors) {
        let texture = view.texture();
        assert_eq!(
            [texture.width(), texture.height()],
            session.status().render_size
        );
        assert_ne!(texture, session.output_texture());
        let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color { r, g, b, a }),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
    }
    session.context().queue().submit([encoder.finish()]);
}

fn check_center(session: &RayReconstruction) {
    let device = session.context().device();
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("RR center pixel"),
        size: 8,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    let mut source = session.output_texture().as_image_copy();
    source.origin.x = 640;
    source.origin.y = 360;
    encoder.copy_texture_to_buffer(
        source,
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: Default::default(),
        },
        wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
    );
    session.context().queue().submit([encoder.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    buffer.slice(..).map_async(wgpu::MapMode::Read, move |r| {
        tx.send(r).unwrap();
    });
    device
        .poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: None,
        })
        .unwrap();
    rx.recv().unwrap().unwrap();
    let data = buffer.slice(..).get_mapped_range().unwrap();
    let red = u16::from_le_bytes([data[0], data[1]]);
    let green = u16::from_le_bytes([data[2], data[3]]);
    eprintln!("RR center FP16 red={red:#06x} green={green:#06x}");
    assert!((0x3800..0x3c00).contains(&red));
    assert!((0x2800..0x3400).contains(&green));
}
