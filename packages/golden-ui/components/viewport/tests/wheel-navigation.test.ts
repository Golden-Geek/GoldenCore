import { expect, test } from 'vitest';
import { wheelZoomDelta } from '../wheel-navigation';

const wheel = { ctrlKey: false, shiftKey: false, deltaMode: 0, deltaX: 0, deltaY: 100 };

test('mouse wheel zooms for pixel detents, line and page units, and browsers without legacy ticks', () => {
	expect(wheelZoomDelta({ ...wheel, wheelDeltaY: -120 })).toBe(100);
	expect(wheelZoomDelta({ ...wheel, deltaY: 80, wheelDeltaY: -96 }, 1.25)).toBe(80);
	expect(wheelZoomDelta({ ...wheel, deltaY: 50, wheelDeltaY: -60 }, 2)).toBe(50);
	expect(wheelZoomDelta({ ...wheel, deltaMode: 1, deltaY: -3 })).toBe(-3);
	expect(wheelZoomDelta({ ...wheel, deltaMode: 2, deltaY: 1 })).toBe(1);
	expect(wheelZoomDelta(wheel)).toBe(100);
});

test('precision scroll pans vertically, horizontally, diagonally and during momentum', () => {
	expect(wheelZoomDelta({ ...wheel, deltaY: 14.5, wheelDeltaY: -14 })).toBeNull();
	expect(wheelZoomDelta({ ...wheel, deltaX: 15, deltaY: 0, wheelDeltaY: 0 })).toBeNull();
	expect(wheelZoomDelta({ ...wheel, deltaX: 15, wheelDeltaY: -120 })).toBeNull();
	expect(wheelZoomDelta({ ...wheel, wheelDeltaY: -120, momentum: true })).toBeNull();
});

test('pinch and Shift-wheel override the scroll mode', () => {
	expect(wheelZoomDelta({ ...wheel, ctrlKey: true, deltaY: -8, wheelDeltaY: 8 })).toBe(-8);
	expect(wheelZoomDelta({ ...wheel, shiftKey: true, deltaX: -16, deltaY: 0 })).toBe(-16);
});
