#![cfg(any(
    all(target_os = "linux", feature = "web-linux-import"),
    all(target_os = "macos", feature = "web-macos-import"),
))]

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use golden_video::plan::{ExternalSource, ExternalTexture, PlanOutput, RenderPlan};
use golden_video::readback::ReadbackFrame;
use golden_video::runtime::{LatePolicy, PlanActivation, PlanSubmission, VideoRuntime};
use golden_video::web::{Command, Connection, Event, FrameTransport, OpenPage, PROTOCOL_VERSION, PageSource, Profile};
use golden_video::{Extent2D, OutputId, TextureId};
use uuid::Uuid;

#[cfg(target_os = "linux")]
use golden_video::web::dma_buf::FrameStream;
#[cfg(target_os = "macos")]
use golden_video::web::io_surface::FrameStream;
#[cfg(target_os = "linux")]
use golden_video::wgpu_backend::{DmaBufDevice as Adapter, DmaBufStatus as Status};
#[cfg(target_os = "macos")]
use golden_video::wgpu_backend::{IoSurfaceDevice as Adapter, IoSurfaceStatus as Status};

#[path = "fixtures/portable_readback.rs"]
mod portable_readback;

#[test]
#[ignore = "requires a portable GPU adapter"]
fn a_web_plan_without_an_import_device_can_render_an_empty_output() {
    let extent = Extent2D::new(64, 32).unwrap();
    let status = Adapter::default();
    let (mut video, frames) = start_renderer(extent, Some(status.clone()));
    let resources = wait_for(|| video.snapshot().resources.filter(|resources| resources.initialized));
    assert_ne!(status.status(), Status::Starting);
    publish_plan(&mut video, FrameStream::new(extent, resources.last_submitted.device));
    let frame = frames.recv_timeout(Duration::from_secs(5)).expect("empty Web output");
    assert_color(frame.pixels.as_slice(), 0, [0, 0, 0, 255]);
}

#[test]
#[ignore = "requires a staged CEF helper and a GPU with native browser frame import"]
fn the_installed_helper_reaches_render_output_and_reuses_frame_slots() {
    let executable = PathBuf::from(std::env::var_os("GOLDEN_WEB_RUNTIME_EXE").expect("staged CEF helper"));
    let extent = Extent2D::new(64, 32).unwrap();
    let status = Adapter::default();
    let (mut video, frames) = start_renderer(extent, Some(status.clone()));
    let adapter = wait_for(|| match status.status() {
        Status::Ready(adapter) => Some(adapter),
        Status::Unavailable => panic!("native browser frame import is unavailable"),
        Status::Starting => None,
    });
    eprintln!("Testing native browser frames on {adapter:?}");
    let stream = FrameStream::new(extent, adapter.generation);
    publish_plan(&mut video, stream.clone());

    let profiles = tempfile::tempdir().unwrap();
    let local = tempfile::tempdir().unwrap();
    std::fs::write(
        local.path().join("index.html"),
        include_str!("fixtures/web-frame-colors.html"),
    )
    .unwrap();
    #[cfg(target_os = "linux")]
    let transport = FrameTransport::DmaBuf {
        render_node: adapter.render_node,
    };
    #[cfg(target_os = "macos")]
    let transport = FrameTransport::IoSurface {
        registry_id: adapter.registry_id,
    };
    let connection = Connection::launch(&executable, profiles.path(), &transport.helper_arguments(), None).unwrap();
    let ready = wait_for(|| connection.events().next().map(Result::unwrap));
    assert!(matches!(
        ready,
        Event::Ready {
            version: PROTOCOL_VERSION,
            ..
        }
    ));
    let page = Uuid::new_v4();
    connection
        .send(Command::Open {
            page,
            config: OpenPage {
                profile: Profile {
                    document: Uuid::new_v4(),
                    channel: Uuid::new_v4(),
                },
                source: PageSource::LocalHtml {
                    directory: local.path().to_owned(),
                    entry: "index.html".to_owned().try_into().unwrap(),
                },
                extent,
                visible: true,
                transport,
            },
        })
        .unwrap();
    let (release_tx, release_rx) = channel();
    let mut released = 0;
    let mut seen = [false; 2];
    wait_for(|| {
        for event in connection.events() {
            if let Event::Error { message, .. } = event.unwrap() {
                panic!("Browser helper: {message}");
            }
        }
        let receive = || {
            #[cfg(target_os = "linux")]
            let frame = connection.receive_dma_buf();
            #[cfg(target_os = "macos")]
            let frame = connection.receive_io_surface();
            frame.unwrap()
        };
        while let Some(frame) = receive() {
            assert_eq!((frame.page, frame.revision), (page, 1));
            let sequence = frame.sequence;
            let release = release_tx.clone();
            // SAFETY: this exact staged helper publishes completed image leases and never reuses
            // a slot until its matching release arrives on this connection.
            unsafe {
                stream.publish(frame, move || {
                    let _ = release.send(sequence);
                })
            }
            .unwrap();
        }
        for sequence in release_rx.try_iter() {
            connection.send(Command::ReleaseFrame { page, sequence }).unwrap();
            released += 1;
        }
        if let Ok(frame) = frames.try_recv() {
            let top = ((8 * 64 + 16) * 4) as usize;
            let bottom = ((24 * 64 + 16) * 4) as usize;
            for (index, expected) in [[32, 64, 128, 255], [64, 128, 32, 255]].into_iter().enumerate() {
                if color_matches(&frame.pixels[top..top + 4], expected) {
                    assert_color(&frame.pixels, bottom, [128, 32, 64, 255]);
                    seen[index] = true;
                }
            }
        }
        (seen == [true; 2] && released >= 2).then_some(())
    });
    stream.clear();
    wait_for(|| {
        let frame = frames.try_recv().ok()?;
        color_matches(&frame.pixels[..4], [0, 0, 0, 255]).then_some(())
    });
}

fn start_renderer(extent: Extent2D, adapter: Option<Adapter>) -> (VideoRuntime, Receiver<ReadbackFrame>) {
    let (renderer, mut frames) = portable_readback::start_renderer(extent, 1, adapter);
    (renderer, frames.pop().unwrap())
}

fn publish_plan(video: &mut VideoRuntime, source: FrameStream) {
    let texture = TextureId::new(1).unwrap();
    let descriptor = source.descriptor();
    #[cfg(target_os = "linux")]
    let source = ExternalSource::DmaBufFrames(source);
    #[cfg(target_os = "macos")]
    let source = ExternalSource::IoSurfaceFrames(source);
    let plan = RenderPlan {
        external_textures: vec![ExternalTexture {
            id: texture,
            descriptor,
            source: Some(source),
        }],
        passes: vec![],
        outputs: vec![PlanOutput {
            id: OutputId::new(1).unwrap(),
            source: texture,
        }],
    };
    let epoch = video.read_time().unwrap().epoch();
    video
        .submit(
            video.project_epoch(),
            PlanSubmission::new(plan),
            PlanActivation::NextFrame(epoch),
            LatePolicy::Activate,
        )
        .unwrap();
}

#[track_caller]
fn wait_for<T>(mut sample: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if let Some(value) = sample() {
            return value;
        }
        assert!(Instant::now() < deadline, "timed out waiting for the browser renderer");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn color_matches(pixel: &[u8], expected: [u8; 4]) -> bool {
    pixel
        .iter()
        .zip(expected)
        .all(|(&actual, expected)| actual.abs_diff(expected) <= 1)
}

fn assert_color(pixels: &[u8], offset: usize, expected: [u8; 4]) {
    let actual = &pixels[offset..offset + 4];
    assert!(color_matches(actual, expected), "expected {expected:?}, got {actual:?}");
}
