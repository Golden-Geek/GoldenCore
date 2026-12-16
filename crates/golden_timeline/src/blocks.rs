use uuid::Uuid;

use crate::extensions::{FadeCurve, PreparedBlockFade};

/// A block's typed timing parameters projected into nanoseconds. The source
/// offset belongs to this instance even when several blocks share an asset.
#[derive(Clone, Copy, Debug)]
pub struct Block {
    pub id: Uuid,
    pub start: u64,
    pub length: u64,
    pub source_offset: u64,
    pub fade_in: u64,
    pub fade_out: u64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BlockSample {
    pub id: Uuid,
    pub source_time: u64,
    /// Opacity of this block over the accumulated visual result.
    pub opacity: f64,
    /// Effective linear contribution after all newer blocks are composited.
    pub weight: f64,
}

struct Entry {
    block: Block,
    end: u64,
    attack: u64,
    release: u64,
    latest_end: u64,
}

/// Built when the layer's timing or sibling order changes. Sampling only
/// inspects the interval of potentially active blocks and reuses caller storage.
pub struct BlockLayer {
    entries: Vec<Entry>,
}

impl BlockLayer {
    pub fn new(mut blocks: Vec<Block>) -> Result<Self, &'static str> {
        blocks.sort_by_key(|block| block.start);
        let mut ends = Vec::with_capacity(blocks.len());
        for block in &blocks {
            if block.length == 0 {
                return Err("block length must be positive");
            }
            ends.push(block.start.checked_add(block.length).ok_or("block end overflow")?);
            block
                .source_offset
                .checked_add(block.length - 1)
                .ok_or("source time overflow")?;
        }
        // Nearest successor reaching each block's end, even with nested overlaps.
        let mut successors = Vec::<usize>::new();
        let mut covered = vec![false; blocks.len()];
        for index in (0..blocks.len()).rev() {
            while successors.last().is_some_and(|&other| ends[other] < ends[index]) {
                successors.pop();
            }
            covered[index] = successors
                .last()
                .is_some_and(|&other| blocks[other].start < ends[index]);
            successors.push(index);
        }
        let mut previous_end = 0u64;
        let mut entries = Vec::with_capacity(blocks.len());
        for (index, &block) in blocks.iter().enumerate() {
            let end = ends[index];
            let overlap = previous_end.saturating_sub(block.start).min(block.length);
            let contained = previous_end > end;
            let attack = if contained {
                block.length.div_ceil(2)
            } else if overlap > 0 {
                overlap
            } else {
                block.fade_in.min(block.length)
            };
            // A successor's attack supplies the outgoing transition. A block
            // wholly inside an earlier block also releases back onto that source.
            let release = if covered[index] {
                0
            } else if contained {
                block.length / 2
            } else {
                block.fade_out.min(block.length)
            };
            previous_end = previous_end.max(end);
            entries.push(Entry {
                block,
                end,
                attack,
                release,
                latest_end: previous_end,
            });
        }
        Ok(Self { entries })
    }

    pub fn sample(&self, position: u64, output: &mut Vec<BlockSample>) {
        self.sample_with_curve(position, output, FadeCurve::Linear);
    }

    /// Samples a block layer with the project's prepared fade choice.
    /// A retired fade uses the native linear curve at the next sample.
    pub fn sample_with_fade(&self, position: u64, output: &mut Vec<BlockSample>, fade: &PreparedBlockFade) {
        self.sample_with_curve(position, output, fade.curve());
    }

    fn sample_with_curve(&self, position: u64, output: &mut Vec<BlockSample>, curve: FadeCurve) {
        output.clear();
        let start = self.entries.partition_point(|entry| entry.latest_end <= position);
        for entry in self.entries[start..]
            .iter()
            .take_while(|entry| entry.block.start <= position)
        {
            if position >= entry.end {
                continue;
            }
            let elapsed = position - entry.block.start;
            let progress = ramp(elapsed, entry.attack).min(ramp(entry.end - position, entry.release));
            let opacity = curve.sample(progress);
            output.push(BlockSample {
                id: entry.block.id,
                source_time: entry.block.source_offset + elapsed,
                opacity,
                weight: opacity,
            });
        }
        let mut remaining = 1.0;
        for sample in output.iter_mut().rev() {
            sample.weight = remaining * sample.opacity;
            remaining *= 1.0 - sample.opacity;
        }
    }
}

fn ramp(elapsed: u64, length: u64) -> f64 {
    if elapsed >= length {
        1.0
    } else {
        elapsed as f64 / length as f64
    }
}
