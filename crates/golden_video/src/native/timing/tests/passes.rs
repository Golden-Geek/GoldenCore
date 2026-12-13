use super::super::{passes::validate, *};
use crate::runtime::{CompletionToken, DeviceGeneration};
use crate::{OutputId, PassId, TextureId};
use uuid::Uuid;

#[test]
fn pass_intervals_are_ordered_and_confined_to_the_correct_stage() {
    let mut frame = GpuTrace {
        token: CompletionToken {
            device: DeviceGeneration::new(Uuid::new_v4(), 2),
            serial: 3,
        },
        context: DiagnosticContext::Renderer,
        status: GpuSampleStatus::Valid,
        passes: None,
        begin: Some(1),
        renderer_inputs_end: Some(3),
        renderer_render_end: Some(8),
        end: Some(12),
        frequency: Some(1000),
        submitted_qpc: None,
        completed_qpc: None,
    };
    let target = TextureId::new(1 << 62 | 7).unwrap();
    let render = GpuWork::Render {
        pass: PassId::new(9).unwrap(),
        target,
        width: 1920,
        height: 1080,
        stage: GpuStage::Raster(crate::plan::RasterPurpose::Scattering(target)),
    };
    let output = GpuWork::Deliver(OutputId::new(18).unwrap(), target);
    let invalid = Err(GpuSampleStatus::Invalid);
    assert_eq!(validate(&frame, render, 1, 3, 8), Ok(()));
    assert_eq!(validate(&frame, render, 1, 2, 5), invalid);
    assert_eq!(validate(&frame, render, 5, 4, 6), invalid);
    assert_eq!(validate(&frame, render, 5, 5, 9), invalid);
    assert_eq!(validate(&frame, render, 5, 7, 6), invalid);
    assert_eq!(validate(&frame, output, 6, 7, 9), invalid);
    assert_eq!(validate(&frame, output, 6, 8, 8), Ok(()));
    assert_eq!(validate(&frame, output, 8, 8, 13), invalid);
    frame.renderer_render_end = None;
    assert_eq!(validate(&frame, render, 1, 3, 6), invalid);
    let trace = GpuPassTrace {
        token: frame.token,
        counters: None,
        work: render,
        ordinal: 1,
        begin: 4,
        end: 6,
    };
    let row = serde_json::to_string(&DiagnosticEvent::GpuPass(trace)).unwrap();
    let DiagnosticEvent::GpuPass(decoded) = serde_json::from_str(&row).unwrap() else {
        panic!()
    };
    assert_eq!(decoded, trace);
}
