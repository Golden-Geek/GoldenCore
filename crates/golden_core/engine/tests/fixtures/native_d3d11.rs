use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io,
    num::{NonZeroU64, NonZeroUsize},
    path::{Path, PathBuf},
    sync::mpsc::Receiver,
    thread,
    time::{Duration, Instant},
};

use golden_core::extensions::{
    DiagnosticCode, ExtensionChange, LocalId, PackageArtifact, PermissionKind, PermissionScope, WireCounter,
    native_helper::{
        NATIVE_D3D11_STREAM_FEATURE, NATIVE_PROTOCOL, NativeCredit, NativeDelivery, NativeFeature, NativeFraming,
        NativeHello, NativeHelperFrame, NativePeer, NativeSession, NativeSessionError, NativeStreamDelivery,
        NativeWrite,
    },
};
use golden_io::owned_process::shared_handles;
use golden_video::{
    AlphaMode, ColorEncoding, Extent2D, OutputId, PixelFormat, TextureDescriptor, TextureId,
    native::{
        AdapterId, D3d11Config, GpuFrameBudget, GpuFrameStream, OutputBinding, SharedTextureWriter, preferred_adapters,
    },
    plan::{ExternalSource, ExternalTexture, PlanLimits, PlanOutput, RenderPlan},
    readback::{ReadbackFrame, readback_channel},
    runtime::{LatePolicy, OutcomeKind, PlanActivation, PlanIdentity, ResourceLimits, RuntimeConfig, VideoRuntime},
};
use serde_json::json;
use windows::Win32::{
    Foundation::{HMODULE, LUID},
    Graphics::{
        Direct3D::{D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_0},
        Direct3D11::*,
        Dxgi::{
            Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC},
            CreateDXGIFactory1, IDXGIAdapter1, IDXGIFactory4,
        },
    },
};

use super::{VARIANT, WAIT, approve, run_directories, runtime, wait_for};

#[path = "native_d3d11_external.rs"]
pub(super) mod external;

const SCOPE: &str = "video-frames";
const COLOR: [u8; 3] = [32, 96, 192];

fn extent() -> Extent2D {
    Extent2D::new(16, 16).unwrap()
}

fn permission(kind: PermissionKind) -> PermissionScope {
    PermissionScope {
        kind,
        scope: SCOPE.parse().unwrap(),
    }
}

fn config() -> RuntimeConfig {
    RuntimeConfig {
        plan_limits: PlanLimits {
            max_passes: 1,
            max_external_textures: 1,
            max_outputs: 1,
            max_dependencies: 4,
            max_texture_dimension: 16,
            max_texture_bytes: 4096,
        },
        resource_limits: ResourceLimits {
            max_bytes: 8 * 1024 * 1024,
            max_in_flight: NonZeroUsize::new(2).unwrap(),
            max_retiring: 2,
        },
        frame_rate: golden_time::RationalRate::new(60, 1).unwrap(),
        additional_frame_rates: vec![],
        max_outstanding: NonZeroUsize::new(4).unwrap(),
        max_input_bytes: NonZeroUsize::new(1024 * 1024).unwrap(),
        max_retained_input_bytes: NonZeroUsize::new(2 * 1024 * 1024).unwrap(),
        recovery_delay: Duration::from_millis(10),
        max_recovery_delay: Duration::from_millis(100),
        notifier: None,
    }
}

fn submit(render: &mut VideoRuntime, stream: GpuFrameStream) -> PlanIdentity {
    let source = TextureId::new(1).unwrap();
    let plan = RenderPlan {
        external_textures: vec![ExternalTexture {
            id: source,
            descriptor: stream.descriptor(),
            source: Some(ExternalSource::GpuFrames(stream)),
        }],
        outputs: vec![PlanOutput {
            id: OutputId::new(1).unwrap(),
            source,
        }],
        ..Default::default()
    };
    let epoch = render.read_time().unwrap().epoch();
    let request = render
        .submit_plan(
            render.project_epoch(),
            plan,
            PlanActivation::NextFrame(epoch),
            LatePolicy::Activate,
        )
        .unwrap();
    wait_for(|| {
        let mut outcomes = Vec::new();
        render.drain_outcomes(&mut outcomes, NonZeroUsize::new(4).unwrap());
        outcomes
            .into_iter()
            .find(|outcome| outcome.request == request)
            .map(|outcome| match outcome.result {
                OutcomeKind::Installed { generation, .. } => generation.identity,
                other => panic!("GPU fixture plan did not install: {other:?}"),
            })
    })
}

fn pixels(receiver: &Receiver<ReadbackFrame>, plan: PlanIdentity, color: [u8; 3]) {
    let deadline = Instant::now() + WAIT;
    loop {
        let frame = receiver
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .unwrap();
        if frame.plan == plan
            && frame.pixels.chunks_exact(4).all(|pixel| {
                pixel[..3]
                    .iter()
                    .zip(color)
                    .all(|(value, expected)| value.abs_diff(expected) <= 2)
            })
        {
            return;
        }
    }
}

fn payload(profile: &Path, package: &str) -> PathBuf {
    wait_for(|| {
        run_directories(profile)
            .into_iter()
            .map(|directory| directory.join("payload"))
            .find(|path| fs::read(path.join("gpu-package")).is_ok_and(|value| value == package.as_bytes()))
    })
}

pub(super) fn verify() {
    let profile = tempfile::tempdir().unwrap();
    let host = runtime(profile.path());
    let manager = host.extensions();
    let binary = fs::read(std::env::current_exe().unwrap()).unwrap();
    let enable = |id: &str, grants: BTreeSet<PermissionScope>| {
        let artifact = PackageArtifact::pack(
            serde_json::from_value(json!({
                "format":"golden.package/1", "sdkAbi":1, "id":id, "name":"GPU Fixture", "version":"1.0.0",
                "permissions":[
                    {"kind":"nativeHelper", "scope":VARIANT, "required":true},
                    {"kind":"sharedStream", "scope":SCOPE, "required":false},
                    {"kind":"externalHandle", "scope":SCOPE, "required":false},
                    {"kind":"gpu", "scope":SCOPE, "required":false}
                ],
                "variants":[{"id":VARIANT, "os":"windows", "arch":"x86_64", "execution":"nativeHelper",
                    "path":"payload/helper.exe", "dependencies":["payload/mode.txt"]}]
            }))
            .unwrap(),
            [
                ("payload/helper.exe".parse().unwrap(), binary.clone()),
                ("payload/mode.txt".parse().unwrap(), b"d3d11".to_vec()),
            ]
            .into(),
            Default::default(),
        )
        .unwrap();
        let selection = manager.stage(artifact.archive_bytes().to_vec()).unwrap();
        approve(&manager, &selection);
        let review = manager.review_activation(&selection).unwrap();
        manager.approve_activation(&selection, review.epoch, &grants).unwrap();
        manager
            .apply(ExtensionChange::Enable {
                selection: selection.clone(),
            })
            .unwrap();
        selection
    };
    let all: BTreeSet<_> = [
        PermissionKind::SharedStream,
        PermissionKind::ExternalHandle,
        PermissionKind::Gpu,
    ]
    .map(permission)
    .into();
    let unbound = enable("test.gpu-unbound", all.clone());
    let scope: LocalId = SCOPE.parse().unwrap();
    let unbound_lease = host.extension_registry().lease(&unbound.package).unwrap();
    assert_eq!(
        host.subscribe_native_d3d11(&unbound_lease, &scope, extent(), 2)
            .err()
            .unwrap()
            .code,
        DiagnosticCode::Unavailable
    );
    manager
        .apply(ExtensionChange::Disable {
            package: unbound.package,
        })
        .unwrap();
    wait_for(|| run_directories(profile.path()).is_empty().then_some(()));

    let adapter = preferred_adapters()
        .unwrap()
        .into_iter()
        .find(|adapter| !adapter.software)
        .unwrap();
    let (sink, frames) = readback_channel();
    let mut render = VideoRuntime::spawn_d3d11(
        config(),
        D3d11Config {
            adapter: adapter.id,
            outputs: vec![OutputBinding::Readback {
                id: OutputId::new(1).unwrap(),
                extent: extent(),
                frames: sink,
            }],
            diagnostics: None,
            output_rates: vec![],
            inputs: Default::default(),
        },
    )
    .unwrap();
    let control = render.d3d11_control().unwrap();
    let target = wait_for(|| control.shared_texture_target());
    let budget = GpuFrameBudget::new(8 * 1024);
    manager.set_native_d3d11_backend(Some((control.clone(), budget.clone())));
    let partial = [PermissionKind::Gpu, PermissionKind::SharedStream]
        .map(permission)
        .into();
    let denied = enable("test.gpu-denied", partial);
    let denied_lease = host.extension_registry().lease(&denied.package).unwrap();
    assert_eq!(
        host.subscribe_native_d3d11(&denied_lease, &scope, extent(), 2)
            .err()
            .unwrap()
            .code,
        DiagnosticCode::PermissionDenied
    );
    let selection = enable("test.gpu-live", all.clone());
    let lease = host.extension_registry().lease(&selection.package).unwrap();
    let directory = payload(profile.path(), selection.package.as_str());
    lease.check().unwrap();
    assert_eq!(
        host.subscribe_native_d3d11(&lease, &"different".parse().unwrap(), extent(), 2)
            .err()
            .unwrap()
            .code,
        DiagnosticCode::PermissionDenied
    );
    fs::write(directory.join("hold-detach"), []).unwrap();
    let subscribe = || host.subscribe_native_d3d11(&lease, &scope, extent(), 2).unwrap();
    let first = subscribe();
    let plan = submit(&mut render, wait_for(|| first.try_stream().unwrap()));
    pixels(&frames, plan, COLOR);
    assert_eq!(
        budget.retained_bytes(),
        5 * extent().width() as u64 * extent().height() as u64 * 4
    );
    let refused = subscribe();
    wait_for(|| match refused.try_stream() {
        Ok(None) => None,
        Ok(Some(_)) => panic!("a second stream exceeded the device budget"),
        Err(fault) => {
            assert_eq!(fault.code, DiagnosticCode::Busy);
            Some(())
        }
    });
    manager.set_native_d3d11_backend(None);
    pixels(&frames, plan, [0; 3]);
    lease.check().unwrap();
    assert!(budget.retained_bytes() > 0);
    assert_eq!(first.try_stream().unwrap_err().code, DiagnosticCode::Unavailable);
    fs::remove_file(directory.join("hold-detach")).unwrap();
    wait_for(|| (budget.retained_bytes() == 0).then_some(()));

    manager.set_native_d3d11_backend(Some((control, budget.clone())));
    let live = subscribe();
    let plan = submit(&mut render, wait_for(|| live.try_stream().unwrap()));
    pixels(&frames, plan, COLOR);
    manager
        .revoke_grant(&selection, &permission(PermissionKind::ExternalHandle))
        .unwrap();
    assert_eq!(live.try_stream().unwrap_err().code, DiagnosticCode::StaleGeneration);
    pixels(&frames, plan, [0; 3]);
    wait_for(|| (budget.retained_bytes() == 0).then_some(()));

    let crashing = enable("test.gpu-crash", all);
    let crashing_lease = host.extension_registry().lease(&crashing.package).unwrap();
    let crashing_payload = payload(profile.path(), crashing.package.as_str());
    let crashed = host
        .subscribe_native_d3d11(&crashing_lease, &scope, extent(), 2)
        .unwrap();
    let plan = submit(&mut render, wait_for(|| crashed.try_stream().unwrap()));
    pixels(&frames, plan, COLOR);
    fs::write(crashing_payload.join("exit-now"), []).unwrap();
    wait_for(|| crashing_lease.check().is_err().then_some(()));
    pixels(&frames, plan, [0; 3]);
    wait_for(|| (!crashing_payload.exists() && budget.retained_bytes() == 0).then_some(()));
    let retirement = render.retirement();
    drop(render);
    assert!(retirement.wait(WAIT));
    assert!(!target.is_live());
    println!(
        "Native production D3D11 verified scoped grants, leased adapter, budget pressure, rendered pixels, crash retirement and withdrawal after backend removal and revocation on {}",
        adapter.description
    );
}

pub(super) fn helper(mut pipe: File) {
    let codec = NativeFraming::default();
    let hello = NativeHello {
        protocol: NATIVE_PROTOCOL,
        features: vec![NativeFeature {
            id: NATIVE_D3D11_STREAM_FEATURE.parse().unwrap(),
            required: false,
        }],
        routes: vec![],
        max_frame_bytes: 4096,
        receive_credit: NativeCredit { frames: 4, bytes: 4096 },
    };
    codec
        .write_helper(&mut pipe, &NativeHelperFrame::Hello { offer: hello.clone() })
        .unwrap();
    let reply = hello
        .verify_accept(codec.read_host(&mut pipe).unwrap().unwrap(), Duration::ZERO)
        .unwrap();
    fs::write("gpu-package", reply.identity.package.as_str()).unwrap();
    thread::spawn(|| {
        loop {
            if Path::new("exit-now").exists() {
                std::process::exit(24);
            }
            thread::sleep(Duration::from_millis(10));
        }
    });
    let mut session = NativeSession::new(NativePeer::Helper, reply, vec![]).unwrap();
    let mut streams = BTreeMap::new();
    let clock = Instant::now();
    loop {
        let delivery = session.read_next(&mut pipe, || clock.elapsed());
        if session.take_retirement().is_some() {
            return;
        }
        match delivery.unwrap() {
            Some(NativeDelivery::Stream(NativeStreamDelivery::Offer {
                stream_id,
                offer,
                discard,
            })) => {
                let info = offer.d3d11.unwrap();
                let key = NonZeroU64::new(offer.mapping_key.get()).unwrap();
                // SAFETY: this helper consumes exactly one record from its trusted inherited channel.
                let handles =
                    unsafe { shared_handles::receive(&mut pipe, key, usize::from(offer.layout.slots)) }.unwrap();
                if discard {
                    drop(handles);
                } else {
                    let descriptor = TextureDescriptor {
                        extent: Extent2D::new(info.width, info.height).unwrap(),
                        format: PixelFormat::Bgra8Unorm,
                        color_encoding: ColorEncoding::Srgb,
                        alpha_mode: AlphaMode::Straight,
                    };
                    let adapter = AdapterId {
                        low: info.adapter_low,
                        high: info.adapter_high,
                    };
                    let (device, source) = source(adapter, descriptor);
                    let writer = SharedTextureWriter::open(device, adapter, descriptor, handles).unwrap();
                    streams.insert(
                        stream_id,
                        Producer {
                            writer,
                            source,
                            bytes: offer.layout.slot_bytes,
                            sent: false,
                            closing: false,
                        },
                    );
                }
                session.respond_to_stream(stream_id, !discard).unwrap();
            }
            Some(NativeDelivery::Stream(NativeStreamDelivery::Close { stream_id })) => {
                streams.get_mut(&stream_id).unwrap().closing = true
            }
            _ => {}
        }
        loop {
            let written = session.write_next(&mut pipe, clock.elapsed());
            if session.take_retirement().is_some() {
                return;
            }
            if written.unwrap() != NativeWrite::Idle {
                continue;
            }
            let mut active = false;
            for (&id, producer) in &mut streams {
                if !producer.closing && !producer.sent {
                    active |= producer.publish(&mut session, id);
                }
            }
            let detached: Vec<_> = streams
                .keys()
                .copied()
                .filter(|&id| session.stream_can_detach(id))
                .collect();
            for id in detached {
                let deadline = Instant::now() + WAIT;
                while Path::new("hold-detach").exists() {
                    assert!(Instant::now() < deadline);
                    thread::sleep(Duration::from_millis(5));
                }
                streams.remove(&id);
                session.acknowledge_stream_close(id).unwrap();
                active = true;
            }
            if !active {
                break;
            }
        }
    }
}

struct Producer {
    writer: SharedTextureWriter,
    source: ID3D11Texture2D,
    bytes: u32,
    sent: bool,
    closing: bool,
}

impl Producer {
    fn publish(&mut self, session: &mut NativeSession, id: WireCounter) -> bool {
        match session.publish_stream_frame(id, self.bytes, |frame| {
            if self
                .writer
                .write_from(frame.slot, &self.source)
                .map_err(io::Error::other)?
            {
                Ok(())
            } else {
                Err(io::ErrorKind::WouldBlock.into())
            }
        }) {
            Ok(Some(_)) => {
                self.sent = true;
                true
            }
            Ok(None) | Err(NativeSessionError::Closing) => false,
            Err(error) => panic!("failed to render fixture image: {error}"),
        }
    }
}

fn source(adapter: AdapterId, descriptor: TextureDescriptor) -> (ID3D11Device, ID3D11Texture2D) {
    let factory: IDXGIFactory4 = unsafe { CreateDXGIFactory1() }.unwrap();
    let adapter: IDXGIAdapter1 = unsafe {
        factory.EnumAdapterByLuid(LUID {
            LowPart: adapter.low,
            HighPart: adapter.high,
        })
    }
    .unwrap();
    let mut device = None;
    let mut context = None;
    // SAFETY: the exact enumerated adapter is retained and both COM destinations are initialized.
    unsafe {
        D3D11CreateDevice(
            &adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&[D3D_FEATURE_LEVEL_11_0]),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )
    }
    .unwrap();
    let device = device.unwrap();
    let mut source = None;
    let mut target = None;
    // SAFETY: the texture is initialized by the GPU clear on the creating device.
    unsafe {
        device
            .CreateTexture2D(
                &D3D11_TEXTURE2D_DESC {
                    Width: descriptor.extent.width(),
                    Height: descriptor.extent.height(),
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
                    ..Default::default()
                },
                None,
                Some(&mut source),
            )
            .unwrap();
        device
            .CreateRenderTargetView(source.as_ref().unwrap(), None, Some(&mut target))
            .unwrap();
        let [b, g, r] = COLOR.map(|value| f32::from(value) / 255.0);
        context
            .unwrap()
            .ClearRenderTargetView(&target.unwrap(), &[r, g, b, 1.0]);
    }
    (device, source.unwrap())
}
