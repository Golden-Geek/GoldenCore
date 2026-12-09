export type BlockTiming = {
	start: number;
	length: number;
	offset: number;
	fadeIn: number;
	fadeOut: number;
};

/** Source duration limits the displayed and editable clip to whole frames. */
export function blockLengthAt(offset: number, sourceDuration: number | undefined, fps: number) {
	if (sourceDuration == null) return Infinity;
	const frames = Math.floor(((sourceDuration - offset) * fps) / 1000 + 1e-8);
	return Math.max(Math.min(sourceDuration, 1000 / fps), (frames * 1000) / fps);
}

export function boundBlockTiming(
	timing: BlockTiming,
	sourceDuration: number | undefined,
	fps: number
) {
	if (sourceDuration == null) return timing;
	const lastFrame = Math.floor(((sourceDuration - 1000 / fps) * fps) / 1000 + 1e-8);
	const offset = Math.min(timing.offset, Math.max(0, (lastFrame * 1000) / fps));
	const length = Math.min(timing.length, blockLengthAt(offset, sourceDuration, fps));
	return { ...timing, offset, length };
}
