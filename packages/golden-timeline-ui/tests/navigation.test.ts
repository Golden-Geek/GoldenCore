import { describe, expect, it } from 'vitest';
import {
	displayTime,
	markerMotion,
	pixelAlignedOffset,
	pixelAlignedWidth,
	overviewView,
	rulerTicks,
	snapTime,
	timeAt,
	zoomAt
} from '../navigation';

describe('cue motion', () => {
	const at = (mode?: boolean, alt = false) =>
		markerMotion({ start: 0, end: 12000 }, 25, [8000, 4000, 1000], 4000, mode, alt);

	it('bounds stretches by a frame and allows ordinary markers to cross', () => {
		expect(at(false).clamp(0)).toBe(1040);
		expect(at(false).clamp(8100)).toBe(7960);
		expect(at().clamp(9200)).toBe(9200);
		expect(at(undefined, true).ripple).toBe(false);
	});

	it('lets ripple pass the old next cue and inverts once at pointer down', () => {
		expect(at(true).clamp(9000)).toBe(9000);
		expect(at(true).clamp(500)).toBe(1040);
		expect(at(true, true).clamp(9000)).toBe(7960);
		expect(at(false, true).ripple).toBe(true);
		expect(at(false, true).span).toBe(12000);
	});
});

describe('timeline navigation', () => {
	it('keeps the time under the pointer fixed while zooming', () => {
		const view = { start: 10_000, end: 90_000 };
		const next = zoomAt(view, 0.25, 0.5, 120_000, 25);
		expect(next).toEqual({ start: 20_000, end: 60_000 });
		expect(timeAt(next, 0.25)).toBe(timeAt(view, 0.25));
		expect(zoomAt(view, 0.25, 100, 120_000, 25)).toEqual({ start: 0, end: 120_000 });
	});

	it('pans the highlighted window in whole-sequence coordinates and clamps both ends', () => {
		const view = { start: 7500, end: 22500 };
		expect(overviewView(view, 15000, 3000, 1, 30000, 30)).toEqual({ start: 10500, end: 25500 });
		expect(overviewView(view, 15000, 90000, 1, 30000, 30)).toEqual({ start: 15000, end: 30000 });
		expect(overviewView(view, 15000, -90000, 1, 30000, 30)).toEqual({ start: 0, end: 15000 });
		expect(overviewView(view, 11250, 0, 0.5, 30000, 30)).toEqual({ start: 9375, end: 16875 });
	});

	it('snaps to the closest edge within screen-space tolerance', () => {
		expect(snapTime(105, [100, 110], 6)).toBe(100);
		expect(snapTime(107, [100, 110], 6)).toBe(110);
		expect(snapTime(105, [100, 110], 4)).toBe(105);
		expect(snapTime(105, [], 4)).toBe(105);
	});

	it('keeps coarse labels stable while subdividing and withholds frames until close zoom', () => {
		for (const width of [590, 610, 700, 810]) {
			const ticks = rulerTicks({ start: 0, end: 20000 }, width, 60);
			expect(ticks.find((t) => t.time === 5000)?.opacity).toBe(1);
			expect(ticks.every((t) => t.time % 1000 === 0 && !t.label.endsWith('s'))).toBe(true);
		}
		expect(
			rulerTicks({ start: 0, end: 200 }, 1000, 60).some((t) => t.time > 0 && t.time < 100)
		).toBe(true);
	});
	it('keeps the playhead on a fixed-width device pixel grid', () => {
		for (const ratio of [1, 1.25, 1.5, 2]) {
			expect(parseFloat(pixelAlignedWidth(ratio)) * ratio).toBeCloseTo(Math.round(ratio));
			for (const pos of [0.07, 0.15, 0.333, 0.501, 0.797]) {
				const physical = parseFloat(pixelAlignedOffset(pos, 731, ratio)) * ratio;
				expect(physical).toBeCloseTo(Math.round(physical));
			}
		}
	});
	it('marks the minute boundary once and bounds tick density on long shows', () => {
		const detail = rulerTicks({ start: 59_000, end: 61_000 }, 900, 25);
		expect(detail.filter((t) => t.time === 60_000)).toEqual([
			{ time: 60_000, label: '1′', major: true, opacity: 1 }
		]);
		expect(rulerTicks({ start: 0, end: 1e12 }, 900, 25).length).toBeLessThan(80);
		expect(displayTime(60_001)).toBe('00:01:00.001');
	});
});
