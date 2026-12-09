import { describe, expect, it } from 'vitest';
import { dragBlockTiming, type BlockTiming } from '../block-timing';

const clip: BlockTiming = { start: 2000, length: 3500, offset: 1000, fadeIn: 123, fadeOut: 0 };

describe('block pointer timing', () => {
	it('bounds a move to the timeline and preserves source timing and fades', () => {
		expect(dragBlockTiming(clip, 'move', -10000, 60, [], 0, 4500, 10000)).toEqual({
			...clip,
			start: 0
		});
		expect(dragBlockTiming(clip, 'move', 10000, 60, [], 0, 4500, 10000)).toEqual({
			...clip,
			start: 6500
		});
	});

	it('stops a left trim at the source start and keeps the right edge fixed', () => {
		expect(dragBlockTiming(clip, 'left', -10000, 60, [], 0, 4500, 10000)).toEqual({
			...clip,
			start: 1000,
			length: 4500,
			offset: 0
		});
	});

	it('stops a right trim at the earlier of the source end and timeline end', () => {
		expect(dragBlockTiming(clip, 'right', 10000, 60, [], 0, 5000, 10000).length).toBe(4000);
		expect(dragBlockTiming(clip, 'right', 10000, 60, [], 0, 5000, 5750).length).toBe(3750);
	});

	it('does not round a moved clip’s length, offset or fades at an odd frame rate', () => {
		const result = dragBlockTiming(clip, 'move', 1234, 59, [], 0);
		expect(result.start).not.toBe(clip.start);
		expect(result).toEqual({ ...clip, start: result.start });
	});
});
