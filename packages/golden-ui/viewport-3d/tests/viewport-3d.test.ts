import { describe, expect, it } from 'vitest';
import fixture from '../../../../crates/golden_video/tests/fixtures/viewport_3d.json';
import {
	axes,
	axisDrag,
	axisHandle,
	camera,
	cameraTransition,
	eulerBasis,
	frameAll,
	orbitByPixels,
	panByPixels,
	planeDrag,
	plus,
	project,
	projectionRows,
	ringDrag,
	rotationRings,
	scale,
	segment,
	wheelZoom,
	zoomLogDistance,
	type Orbit,
	type V2,
	type V3
} from '../index.ts';

const viewport: V2 = [800, 450];
const home: Orbit = { target: [0, 0, 0], yaw: Math.PI, pitch: 0, distance: 8, orthographic: 0 };

describe('3D viewport', () => {
	it('sends the same projections as the instanced GPU fixture for both views', () => {
		for (const { orbit, rows, pixels } of fixture.views) {
			const view = camera({ ...orbit, target: orbit.target as V3 }, fixture.viewport as V2);
			projectionRows(view).forEach((row, i) =>
				row.forEach((value, j) => expect(value).toBeCloseTo(rows[i][j], 10))
			);
			const sample = fixture.positions.map((point) => project(view, point as V3)?.map(Math.floor));
			expect(sample).toEqual(pixels);
		}
	});

	it('orbits out of a snapped view, pans in screen units, and frames bounds in a narrow aperture', () => {
		const snapped = { ...home, orthographic: 1 };
		const turned = orbitByPixels(snapped, [42, 16], viewport);
		expect(turned.orthographic).toBe(0);
		const first = camera(turned, viewport);
		const shift: V2 = [30, -12];
		const pan = panByPixels(turned, shift, viewport);
		const after = camera(pan, viewport);
		const point = project(first, turned.target)!;
		const moved = project(after, turned.target)!;
		expect(moved[0] - point[0]).toBeCloseTo(shift[0]);
		expect(moved[1] - point[1]).toBeCloseTo(shift[1]);
		const end = frameAll(
			pan,
			[
				{ center: [-5, 0, 0], radius: 2 },
				{ center: [5, 0, 0], radius: 1 }
			],
			0.4
		);
		const narrow: V2 = [180, 450];
		for (const x of [-7, 6]) {
			const at = project(camera(end, narrow), [x, 0, 0])!;
			expect(at[0]).toBeGreaterThan(0);
			expect(at[0]).toBeLessThan(narrow[0]);
		}
		expect(cameraTransition(pan, end, 1)).toEqual(end);
		const wheel = wheelZoom({ deltaMode: 0, deltaY: 120, ctrlKey: false }, viewport[1]);
		expect(wheel.notched).toBe(true);
		expect(zoomLogDistance(Math.log(home.distance), wheel.logDelta)).toBeGreaterThan(
			Math.log(home.distance)
		);
	});

	it('solves local axis, view plane, and ring drags with a frozen camera', () => {
		const view = camera(home, viewport);
		const origin: V3 = [0, 0, 0];
		const axis = eulerBasis([14, 18, 30])[0];
		const handle = axisHandle(view, origin, axis, 1)!;
		const begin = project(view, handle)!;
		const target = project(view, plus(handle, scale(axis, 0.5)))!;
		expect(axisDrag(view, begin, origin, axis, handle)(target)).toBeCloseTo(0.5);
		const plane = planeDrag(view, project(view, origin)!, origin, axes[2])!;
		expect(plane(project(view, [1, 0.5, 0])!)?.[1]).toBeCloseTo(0.5);
		const ring = rotationRings(view, origin, axes).outer;
		const turn = ringDrag(
			view,
			project(view, ring[0])!,
			origin,
			axes[2],
			ring.map((point, i) => [point, ring[(i + 1) % ring.length]]),
			ring[0]
		);
		expect(turn(project(view, ring[16])!)).toBeCloseTo(90);
		expect(turn(project(view, ring[32])!)).toBeCloseTo(180);
		expect(segment(view, [0, 0, -9], [0, 0, 1])).not.toBeNull();
	});
});
