use std::{
    env,
    io::{self, Write},
    os::windows::io::AsRawHandle,
    time::Duration,
};

use golden_extensions::{
    ContentDigest, WireCounter,
    native_helper::{
        NATIVE_D3D11_STREAM_FEATURE, NATIVE_D3D11_STREAM_FORMAT, NATIVE_PROTOCOL, NativeCredit, NativeD3d11Stream,
        NativeDelivery, NativeFeature, NativeFraming, NativeHello, NativeHelperFrame, NativeHostFrame,
        NativeHostHandshake, NativeHostPolicy, NativeIdentity, NativePeer, NativeSession, NativeStreamDelivery,
        NativeStreamLayout, NativeStreamOffer, NativeStreamOverflow, NativeWrite,
    },
};
use golden_io::owned_process::{ProcessSpec, RootProcessState, SuspendedProcess, take_inherited_control};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};

use super::*;
use crate::{Extent2D, native::preferred_adapters};

const WAIT: Duration = Duration::from_secs(8);
const NOW: Duration = Duration::ZERO;
const KEY: NonZeroU64 = NonZeroU64::MIN;
const CHILD: &str = "native::frames::shared_texture_slots::tests::owned_gpu_producer";
const PIXEL: [u8; 4] = [31, 97, 203, 255];

fn descriptor() -> TextureDescriptor {
    TextureDescriptor {
        extent: Extent2D::new(16, 16).unwrap(),
        format: PixelFormat::Bgra8Unorm,
        color_encoding: ColorEncoding::Srgb,
        alpha_mode: AlphaMode::Straight,
    }
}

fn feature() -> NativeFeature {
    NativeFeature {
        id: NATIVE_D3D11_STREAM_FEATURE.parse().unwrap(),
        required: true,
    }
}

fn window() -> NativeCredit {
    NativeCredit { frames: 4, bytes: 4096 }
}

fn receive(pipe: &mut ControlPipe, session: &mut NativeSession) -> Option<NativeDelivery> {
    session
        .read_next(&mut pipe.until(Instant::now() + WAIT), || NOW)
        .unwrap()
}

fn flush(session: &mut NativeSession, transport: &mut impl Write) {
    while match session.write_next(transport, NOW).unwrap() {
        NativeWrite::Idle => false,
        NativeWrite::Sent => true,
        other => panic!("expected stream control, got {other:?}"),
    } {}
}

#[test]
#[ignore = "requires a hardware D3D11 adapter"]
fn native_helper_gpu_slots_round_trip() {
    let adapter = preferred_adapters()
        .unwrap()
        .into_iter()
        .find(|adapter| !adapter.software)
        .unwrap();
    for mode in ["graceful", "mismatch", "crash"] {
        verify(mode, adapter.id);
    }
    println!(
        "Native D3D11 streams verified on {} with GPU pixel transfer, adapter refusal, close crossing, and crash retirement",
        adapter.description
    );
}

fn verify(mode: &str, adapter: AdapterId) {
    let diagnostics = tempfile::tempdir().unwrap();
    let child_log = diagnostics.path().join("producer-error.txt");
    let mut launch = ProcessSpec::new(env::current_exe().unwrap());
    launch.arguments = ["--ignored", "--exact", CHILD, "--"]
        .into_iter()
        .map(Into::into)
        .collect();
    launch.arguments.extend([child_log.as_os_str().to_owned(), mode.into()]);
    let (candidate, mut pipe) = SuspendedProcess::create_with_control(&launch).unwrap();
    let process = candidate.resume().unwrap();
    let bytes = descriptor().byte_len().unwrap();
    let budget = GpuFrameBudget::new(bytes * 5);
    assert!(matches!(
        SharedTextureReader::new(adapter, descriptor(), 3, &budget),
        Err(SharedTextureError::Capacity)
    ));
    assert_eq!(budget.retained_bytes(), 0);
    let mut reader = SharedTextureReader::new(adapter, descriptor(), 2, &budget).unwrap();
    let stream = reader.stream();
    assert_eq!(budget.retained_bytes(), bytes * 5);
    assert!(!reader.discard_frame(0).unwrap());

    let codec = NativeFraming::default();
    let hello = codec
        .read_helper(&mut pipe.until(Instant::now() + WAIT))
        .unwrap()
        .unwrap();
    let accepted = NativeHostHandshake::new(
        NativeIdentity {
            package: "studio.d3d11-fixture".parse().unwrap(),
            archive_digest: ContentDigest::hash(b"native-d3d11-fixture"),
            variant: "windows-x64".parse().unwrap(),
            generation: WireCounter::new(1),
        },
        NativeHostPolicy {
            features: vec![feature()],
            routes: vec![],
            max_frame_bytes: 4096,
            to_host_credit: window(),
            to_helper_credit: window(),
        },
    )
    .unwrap()
    .admit(hello, NOW)
    .unwrap();
    let mut session = NativeSession::new(NativePeer::Host, accepted.clone(), vec![]).unwrap();
    assert!(!session.supports_shared_streams());
    assert!(session.supports_d3d11_streams());
    codec
        .write_host(
            &mut pipe.until(Instant::now() + WAIT),
            &NativeHostFrame::Accept { session: accepted },
        )
        .unwrap();
    let stream_id = session
        .open_stream(NativeStreamOffer {
            mapping_key: WireCounter::new(KEY.get()),
            scope: "frames".parse().unwrap(),
            layout: NativeStreamLayout {
                format: NATIVE_D3D11_STREAM_FORMAT.parse().unwrap(),
                slots: 2,
                slot_bytes: bytes as u32,
                overflow: NativeStreamOverflow::Backpressure,
            },
            d3d11: Some(NativeD3d11Stream {
                adapter_low: adapter.low,
                adapter_high: adapter.high,
                width: descriptor().extent.width(),
                height: descriptor().extent.height(),
            }),
        })
        .unwrap();
    let deadline = Instant::now() + WAIT;
    if mode == "graceful" {
        let (other, mut other_pipe) = SuspendedProcess::create_with_control(&launch).unwrap();
        assert_eq!(
            reader
                .send(&process, &mut other_pipe, KEY, deadline)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidInput
        );
        other.terminate(1).unwrap();
        assert!(other.wait_tree(WAIT).unwrap());
    }
    assert_eq!(
        session.write_next(&mut pipe.until(deadline), NOW).unwrap(),
        NativeWrite::StreamOffered(stream_id)
    );
    reader.send(&process, &mut pipe, KEY, deadline).unwrap();
    assert_eq!(
        receive(&mut pipe, &mut session),
        Some(NativeDelivery::Stream(NativeStreamDelivery::Opened {
            stream_id,
            accepted: mode != "mismatch",
        }))
    );
    let retained = match mode {
        "graceful" => {
            let Some(NativeDelivery::Stream(NativeStreamDelivery::Ready {
                stream_id: first,
                frame,
                discard: false,
            })) = receive(&mut pipe, &mut session)
            else {
                panic!(
                    "expected first ready texture. Producer: {}",
                    std::fs::read_to_string(&child_log).unwrap_or_default()
                );
            };
            assert_eq!(first, stream_id);
            until_ready(|| reader.copy_frame(frame.slot));
            let image = stream.sample().unwrap().image.unwrap();
            verify_pixels(adapter, &image);
            session.release_stream_frame(stream_id, frame).unwrap();
            session.close_stream(stream_id).unwrap();
            flush(&mut session, &mut pipe.until(Instant::now() + WAIT));
            let Some(NativeDelivery::Stream(NativeStreamDelivery::Ready {
                stream_id: second,
                frame,
                discard: true,
            })) = receive(&mut pipe, &mut session)
            else {
                panic!("expected a keyed handoff for a frame crossing close");
            };
            assert_eq!(second, stream_id);
            until_ready(|| reader.discard_frame(frame.slot));
            session.release_stream_frame(stream_id, frame).unwrap();
            flush(&mut session, &mut pipe.until(Instant::now() + WAIT));
            assert_eq!(
                receive(&mut pipe, &mut session),
                Some(NativeDelivery::Stream(NativeStreamDelivery::Closed { stream_id }))
            );
            assert!(session.stream_reservations().is_empty());
            Some(image)
        }
        "crash" => {
            assert!(matches!(
                receive(&mut pipe, &mut session),
                Some(NativeDelivery::Stream(NativeStreamDelivery::Ready { .. }))
            ));
            assert_eq!(session.stream_reservations().len(), 1);
            None
        }
        _ => None,
    };
    assert!(process.wait_tree(WAIT).unwrap());
    assert_eq!(
        process.snapshot().unwrap().root,
        RootProcessState::Exited(if mode == "crash" { 23 } else { 0 })
    );
    assert_eq!(budget.retained_bytes(), bytes * 5);
    drop(reader);
    assert!(stream.sample().unwrap().image.is_none());
    assert_eq!(budget.retained_bytes(), if retained.is_some() { bytes * 3 } else { 0 });
    drop(retained);
    assert_eq!(budget.retained_bytes(), 0);
}

fn until_ready(mut attempt: impl FnMut() -> Result<bool, SharedTextureError>) {
    let deadline = Instant::now() + WAIT;
    while !attempt().unwrap() {
        assert!(Instant::now() < deadline, "keyed mutex did not become available");
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
#[ignore = "owned test executable entry point"]
fn owned_gpu_producer() {
    let args: Vec<_> = env::args_os().collect();
    let Some(mode @ ("graceful" | "mismatch" | "crash")) = args.iter().rev().nth(1).and_then(|mode| mode.to_str())
    else {
        return;
    };
    let child_log = args.iter().rev().nth(2).unwrap().clone();
    std::panic::set_hook(Box::new(move |info| {
        let _ = std::fs::write(&child_log, info.to_string());
    }));
    // SAFETY: this test is invoked in a process created with the owner's private endpoint.
    let mut endpoint = unsafe { take_inherited_control(args.last().unwrap()) }.unwrap();
    let codec = NativeFraming::default();
    let hello = NativeHello {
        protocol: NATIVE_PROTOCOL,
        features: vec![feature()],
        routes: vec![],
        max_frame_bytes: 4096,
        receive_credit: window(),
    };
    codec
        .write_helper(&mut endpoint, &NativeHelperFrame::Hello { offer: hello.clone() })
        .unwrap();
    let accepted = hello
        .verify_accept(codec.read_host(&mut endpoint).unwrap().unwrap(), NOW)
        .unwrap();
    let mut session = NativeSession::new(NativePeer::Helper, accepted, vec![]).unwrap();
    let Some(NativeDelivery::Stream(NativeStreamDelivery::Offer {
        stream_id,
        offer,
        discard: false,
    })) = session.read_next(&mut endpoint, || NOW).unwrap()
    else {
        panic!("expected a GPU offer");
    };
    let info = offer.d3d11.unwrap();
    let adapter = AdapterId {
        low: info.adapter_low,
        high: info.adapter_high,
    };
    let device = Device::new(adapter).unwrap();
    let key = NonZeroU64::new(offer.mapping_key.get()).unwrap();
    // SAFETY: the owner has just sent one bounded handle transfer on this private channel.
    let handles = unsafe { shared_handles::receive(&mut endpoint, key, usize::from(offer.layout.slots)) }.unwrap();
    if mode == "mismatch" {
        let wrong = AdapterId {
            low: adapter.low ^ 1,
            high: adapter.high,
        };
        assert!(matches!(
            SharedTextureWriter::open(device.device.clone(), wrong, descriptor(), handles),
            Err(SharedTextureError::Adapter)
        ));
        session.respond_to_stream(stream_id, false).unwrap();
        flush(&mut session, &mut endpoint);
        return;
    }
    let mut writer = SharedTextureWriter::open(device.device.clone(), adapter, descriptor(), handles).unwrap();
    session.respond_to_stream(stream_id, true).unwrap();
    flush(&mut session, &mut endpoint);
    let source = make_texture(&device, D3D11_USAGE_DEFAULT);
    let mut target = None;
    // SAFETY: this texture was allocated as a render target on the producer's device.
    unsafe { device.device.CreateRenderTargetView(&source, None, Some(&mut target)) }.unwrap();
    let [blue, green, red, alpha] = PIXEL.map(|channel| f32::from(channel) / 255.0);
    // SAFETY: the target is live and the producer uses this immediate context on one thread.
    unsafe {
        device
            .context
            .ClearRenderTargetView(&target.unwrap(), &[red, green, blue, alpha])
    };
    for _ in 0..offer.layout.slots {
        session
            .publish_stream_frame(stream_id, offer.layout.slot_bytes, |frame| {
                until_ready(|| writer.write_from(frame.slot, &source));
                Ok(())
            })
            .unwrap()
            .unwrap();
        flush(&mut session, &mut endpoint);
        if mode == "crash" {
            std::process::exit(23);
        }
    }
    while !session.stream_can_detach(stream_id) {
        session.read_next(&mut endpoint, || NOW).unwrap();
    }
    drop(writer);
    session.acknowledge_stream_close(stream_id).unwrap();
    flush(&mut session, &mut endpoint);
}

fn make_texture(device: &Device, usage: D3D11_USAGE) -> ID3D11Texture2D {
    let mut texture = None;
    let extent = descriptor().extent;
    // SAFETY: the descriptor defines fixed initialized metadata. A GPU clear writes the producer pixels.
    unsafe {
        device.device.CreateTexture2D(
            &D3D11_TEXTURE2D_DESC {
                Width: extent.width(),
                Height: extent.height(),
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: usage,
                BindFlags: if usage == D3D11_USAGE_DEFAULT {
                    D3D11_BIND_RENDER_TARGET.0 as u32
                } else {
                    0
                },
                CPUAccessFlags: if usage == D3D11_USAGE_STAGING {
                    D3D11_CPU_ACCESS_READ.0 as u32
                } else {
                    0
                },
                ..Default::default()
            },
            None,
            Some(&mut texture),
        )
    }
    .unwrap();
    texture.unwrap()
}

fn verify_pixels(adapter: AdapterId, image: &super::super::GpuImage) {
    let consumer = Device::new(adapter).unwrap();
    let importer: ID3D11Device1 = consumer.device.cast().unwrap();
    let pixels: ID3D11Texture2D =
        unsafe { importer.OpenSharedResource1(HANDLE(image.shared_texture_handle().as_raw_handle())) }.unwrap();
    let mutex = pixels.cast::<IDXGIKeyedMutex>().unwrap();
    until_ready(|| Ok(acquire(&mutex, READER_KEY)?));
    let staging = make_texture(&consumer, D3D11_USAGE_STAGING);
    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
    // SAFETY: the consumer holds the image lease and its keyed read lock through the test readback.
    unsafe {
        consumer.context.CopyResource(&staging, &pixels);
        consumer
            .context
            .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
            .unwrap();
        let extent = descriptor().extent;
        for y in 0..extent.height() as usize {
            let row = mapped.pData.cast::<u8>().add(y * mapped.RowPitch as usize);
            for x in 0..extent.width() as usize {
                assert_eq!(row.add(x * 4).cast::<[u8; 4]>().read_unaligned(), PIXEL);
            }
        }
        consumer.context.Unmap(&staging, 0);
        mutex.ReleaseSync(WRITER_KEY).unwrap();
    }
}
