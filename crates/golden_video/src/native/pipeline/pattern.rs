pub(super) mod frame;
mod storage;
pub(super) use crate::plan::canvas::packet::PatternParameters;
use frame::{AsciiLine, FrameText};
pub(super) use storage::PatternBuffer;

#[cfg(test)]
use crate::plan::canvas::packet::{PrimitiveParameters, spatial};
#[cfg(test)]
use crate::plan::{CanvasPrimitive, CanvasShape};
use crate::plan::{Pattern, canvas::TextSource};
#[cfg(test)]
mod tests;

impl PatternParameters {
    #[cfg(test)]
    pub(super) fn new(pattern: &Pattern, mapped: bool) -> Self {
        Self::with_frame(pattern, mapped, FrameText::default())
    }

    pub(super) fn with_frame(pattern: &Pattern, mapped: bool, frame: FrameText) -> Self {
        let clock = std::cell::OnceCell::new();
        let fps = std::cell::OnceCell::new();
        Self::pack(pattern, mapped, |source| {
            let line = match source {
                TextSource::LocalTime => clock.get_or_init(|| AsciiLine::clock(frame)),
                TextSource::FrameRate => fps.get_or_init(|| AsciiLine::fps(frame)),
                _ => unreachable!("only live labels require frame text"),
            };
            &line.bytes[..line.len]
        })
    }
}
