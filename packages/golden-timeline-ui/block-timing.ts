import { frameTime, snapTime } from './navigation';

export type BlockTiming = {
	start: number;
	length: number;
	offset: number;
	fadeIn: number;
	fadeOut: number;
};
export type BlockHandle = 'move' | 'left' | 'right' | 'fadeIn' | 'fadeOut';

/** Source duration limits the displayed and editable clip to whole frames. */
export function blockLengthAt(offset: number, sourceDuration: number | undefined, fps: number) {
	if (sourceDuration == null) return Infinity;
	const frames = Math.floor(((sourceDuration - offset) * fps) / 1000 + 1e-8);
	return Math.max(1000 / fps, (frames * 1000) / fps);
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

/** Project the pointer onto legal timing before displaying or committing a gesture. */
export function dragBlockTiming(
	initial: BlockTiming,
	handle: BlockHandle,
	delta: number,
	fps: number,
	targets: readonly number[],
	tolerance: number,
	sourceDuration?: number,
	timelineDuration = Infinity
): BlockTiming {
	const frame = 1000 / fps;
	const end = initial.start + initial.length;
	const snap = (time: number) => frameTime(snapTime(time, targets, tolerance), fps);
	const floorFrame = (time: number) => (Math.floor((time * fps) / 1000 + 1e-8) * 1000) / fps;
	const clamp = (value: number, min: number, max: number) => Math.max(min, Math.min(max, value));
	switch (handle) {
		case 'move': {
			const start = initial.start + delta;
			const finish = end + delta;
			const left = snapTime(start, targets, Infinity) - start;
			const right = snapTime(finish, targets, Infinity) - finish;
			const nearest = Math.abs(left) <= Math.abs(right) ? left : right;
			const adjustment = targets.length && Math.abs(nearest) <= tolerance ? nearest : 0;
			return {
				...initial,
				start: clamp(
					frameTime(start + adjustment, fps),
					0,
					floorFrame(timelineDuration - initial.length)
				)
			};
		}
		case 'left': {
			const start = clamp(
				snap(initial.start + delta),
				Math.max(0, initial.start - initial.offset),
				end - frame
			);
			return {
				...initial,
				start,
				offset: Math.max(0, initial.offset + (start - initial.start)),
				length: end - start
			};
		}
		case 'right':
			return {
				...initial,
				length: clamp(
					snap(end + delta) - initial.start,
					frame,
					Math.min(
						blockLengthAt(initial.offset, sourceDuration, fps),
						floorFrame(timelineDuration - initial.start)
					)
				)
			};
		case 'fadeIn':
		case 'fadeOut':
			return {
				...initial,
				[handle]: clamp(
					frameTime(initial[handle] + (handle === 'fadeIn' ? delta : -delta), fps),
					0,
					initial.length
				)
			};
	}
}
