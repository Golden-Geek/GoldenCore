import { describe, expect, it } from 'vitest';
import type { ExtensionViewportFrame } from '../../../../generated/extension_contracts/ExtensionViewportFrame';
import type { ExtensionViewportInput } from '../../../../generated/extension_contracts/ExtensionViewportInput';
import {
	createViewportInputQueue,
	hitViewportTool,
	readViewportFrame,
	viewportPressure
} from '../viewport-presentation';

const hit = { x: 0.1, y: 0.1, width: 0.2, height: 0.2 };
const frame: ExtensionViewportFrame = {
	text: 'Meter',
	aspect: 1.6,
	overlays: [{ bounds: hit, tone: 'accent' }],
	defaultTool: 'position',
	tools: [
		{ id: 'position', label: 'Position', hit, delivery: 'latest' },
		{ id: 'select_shape', label: 'Stroke', hit, delivery: 'stroke' }
	]
};

describe('isolated viewport preparation', () => {
	it('accepts a bounded complete frame and chooses the selected tool before the default', () => {
		expect(readViewportFrame(JSON.stringify(frame))).toEqual(frame);
		expect(hitViewportTool(frame, 'select_shape', { x: 0.2, y: 0.2 })?.id).toBe('select_shape');
		expect(hitViewportTool(frame, null, { x: 0.2, y: 0.2 })?.id).toBe('position');
		expect(hitViewportTool(frame, null, { x: 0.9, y: 0.9 })).toBeUndefined();
	});

	it('rejects styles, unbounded geometry, duplicate tools and unknown defaults', () => {
		for (const value of [
			{ ...frame, defaultTool: 'unknown' },
			{ ...frame, tools: [frame.tools[0], frame.tools[0]] },
			{
				...frame,
				overlays: [{ bounds: hit, tone: 'accent', style: 'url(https://invalid.invalid)' }]
			},
			{ ...frame, tools: [{ ...frame.tools[0], hit: { ...hit, width: 2 } }] },
			{ ...frame, aspect: Number.POSITIVE_INFINITY }
		])
			expect(readViewportFrame(JSON.stringify(value))).toBeNull();
	});
});

describe('viewport input waiting for its worker', () => {
	const sample = (phase: ExtensionViewportInput['phase'], x = 0): ExtensionViewportInput => ({
		phase,
		gesture: 1,
		tool: 'position',
		x,
		y: 0
	});

	it('replaces only the latest move between fixed gesture boundaries', () => {
		const queue = createViewportInputQueue();
		queue.push(sample('begin'), 'latest');
		queue.push(sample('move', 0.2), 'latest');
		queue.push(sample('move', 0.4), 'latest');
		queue.push(sample('end', 0.4), 'latest');
		expect(queue.take()).toEqual([sample('begin'), sample('move', 0.4), sample('end', 0.4)]);
	});

	it('preserves ordered samples and reserves cancellation when a stroke fills the queue', () => {
		const queue = createViewportInputQueue();
		const first = sample('begin');
		const ordered = Array.from({ length: 62 }, (_, index) => ({
			...sample('move', index / 100),
			pressure: viewportPressure({ pointerType: 'pen', pressure: index / 62 })
		}));
		expect(queue.push(first, 'stroke')).toBe(true);
		for (const point of ordered) expect(queue.push(point, 'stroke')).toBe(true);
		expect(queue.push(sample('move', 0.9), 'stroke')).toBe(false);
		const cancelled = sample('cancel', 0.61);
		expect(queue.push(cancelled, 'stroke')).toBe(true);
		const batch = queue.take();
		expect(batch).toHaveLength(32);
		expect([...batch, ...queue.take()]).toEqual([first, ...ordered, cancelled]);
		expect(queue.take()).toEqual([]);
	});

	it('preserves pen force, bounds malformed samples and keeps mouse marks at full strength', () => {
		expect(viewportPressure({ pointerType: 'pen', pressure: 0.25 })).toBe(0.25);
		expect(viewportPressure({ pointerType: 'pen', pressure: 1.2 })).toBe(1);
		expect(viewportPressure({ pointerType: 'touch', pressure: -0.1 })).toBe(0);
		expect(viewportPressure({ pointerType: 'pen', pressure: NaN })).toBe(0);
		expect(viewportPressure({ pointerType: 'mouse', pressure: 0.5 })).toBe(1);
	});
});
