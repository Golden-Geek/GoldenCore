use std::num::NonZeroUsize;
use std::sync::mpsc::Receiver;
use std::time::Duration;

use golden_time::RationalRate;
use golden_video::plan::PlanLimits;
use golden_video::readback::{ReadbackFrame, readback_channel};
use golden_video::runtime::{ResourceLimits, RuntimeConfig, VideoRuntime};
#[cfg(all(target_os = "linux", feature = "web-linux-import"))]
use golden_video::wgpu_backend::DmaBufDevice;
#[cfg(all(target_os = "macos", feature = "web-macos-import"))]
use golden_video::wgpu_backend::IoSurfaceDevice;
use golden_video::wgpu_backend::{ReadbackOutput, WgpuConfig};
use golden_video::{Extent2D, OutputId};

pub fn start_renderer(
    extent: Extent2D,
    count: u64,
    #[cfg(all(target_os = "linux", feature = "web-linux-import"))] dma_buf: Option<DmaBufDevice>,
    #[cfg(all(target_os = "macos", feature = "web-macos-import"))] io_surface: Option<IoSurfaceDevice>,
) -> (VideoRuntime, Vec<Receiver<ReadbackFrame>>) {
    let config = RuntimeConfig {
        plan_limits: PlanLimits {
            max_passes: 24,
            max_external_textures: 4,
            max_outputs: 12,
            max_dependencies: 48,
            max_texture_dimension: 1024,
            max_texture_bytes: 1024 * 1024,
        },
        resource_limits: ResourceLimits {
            max_bytes: 4 * 1024 * 1024,
            max_in_flight: NonZeroUsize::new(2).unwrap(),
            max_retiring: 2,
        },
        frame_rate: RationalRate::new(60, 1).unwrap(),
        additional_frame_rates: Vec::new(),
        max_outstanding: NonZeroUsize::new(4).unwrap(),
        max_input_bytes: NonZeroUsize::new(16 * 1024).unwrap(),
        max_retained_input_bytes: NonZeroUsize::new(64 * 1024).unwrap(),
        recovery_delay: Duration::from_millis(20),
        max_recovery_delay: Duration::from_millis(100),
        notifier: None,
    };
    let (outputs, frames) = (1..=count)
        .map(|id| {
            let (sender, receiver) = readback_channel();
            (
                ReadbackOutput {
                    id: OutputId::new(id).unwrap(),
                    extent,
                    frames: sender,
                },
                receiver,
            )
        })
        .unzip();
    let renderer = VideoRuntime::spawn_wgpu(
        config,
        WgpuConfig {
            outputs,
            windows: None,
            #[cfg(all(target_os = "linux", feature = "web-linux-import"))]
            dma_buf,
            #[cfg(all(target_os = "macos", feature = "web-macos-import"))]
            io_surface,
        },
    )
    .unwrap();
    (renderer, frames)
}
