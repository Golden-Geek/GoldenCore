//! Shared, device-independent sequence evaluation. Hosts supply a Golden monotonic
//! observation and schedule their layer effects from the returned traversal.

mod blocks;
pub mod extensions;
mod frames;
mod layers;
pub mod nodes;
mod transport;

pub use blocks::{Block, BlockLayer, BlockSample};
pub use transport::{Advance, Cue, CueAction, PlaybackRun, SeekPhase, SeekPolicy, Sequence, Span, Transport};
