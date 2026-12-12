import {
	axes,
	clamp,
	cross,
	dot,
	length,
	minus,
	normalize,
	plus,
	radians,
	scale,
	turn,
	wrap,
	type Basis,
	type V2,
	type V3
} from './vector.ts';
import { project, ray, worldPerPixel, type View } from './camera.ts';

/** Build the axes by composing right-handed Euler angles in X, Y, Z order, in degrees. */
export function eulerBasis(rotation: V3): Basis {
	const [x, y, z] = rotation.map((v) => v * radians);
	const [sx, cx, sy, cy, sz, cz] = [
		Math.sin(x),
		Math.cos(x),
		Math.sin(y),
		Math.cos(y),
		Math.sin(z),
		Math.cos(z)
	];
	return [
		[cy * cz, cy * sz, -sy],
		[sx * sy * cz - cx * sz, sx * sy * sz + cx * cz, sx * cy],
		[cx * sy * cz + sx * sz, cx * sy * sz - sx * cz, cx * cy]
	];
}

/** Compose a right-handed world-space rotation and return the nearest equivalent Euler triple. */
export function rotateEuler(rotation: V3, axis: V3, angle: number, previous = rotation): V3 {
	if (Math.abs(angle) < 1e-10) return [...rotation];
	const c = Math.cos(angle * radians);
	const s = Math.sin(angle * radians);
	const [x, y, z] = eulerBasis(rotation).map((v) => turn(v, axis, c, s));
	const reference = previous;
	const horizontal = Math.hypot(x[0], x[1]);
	const pitch = Math.atan2(-x[2], horizontal) / radians;
	const nearPrevious = (v: V3) => v.map((a, i) => reference[i] + wrap(a - reference[i], 360)) as V3;
	if (horizontal < 1e-8) {
		const coupled = Math.atan2(-y[0], y[1]) / radians;
		return nearPrevious([reference[0], pitch, coupled + Math.sign(pitch) * reference[0]]);
	}
	const roll = Math.atan2(y[2], z[2]) / radians;
	const yaw = Math.atan2(x[1], x[0]) / radians;
	const a = nearPrevious([roll, pitch, yaw]);
	const b = nearPrevious([roll + 180, 180 - pitch, yaw + 180]);
	return length(minus(a, reference)) <= length(minus(b, reference)) ? a : b;
}

/** Solve the closest point of the pointer ray on the handle axis in world units. */
export function axisCoordinate(view: View, pointer: V2, anchor: V3, axis: V3): number | null {
	const hit = ray(view, pointer);
	const direction = normalize(hit.direction);
	const delta = minus(hit.origin, anchor);
	const along = dot(direction, axis);
	const divisor = 1 - along * along;
	return divisor > 0.025 ? (dot(axis, delta) - along * dot(direction, delta)) / divisor : null;
}

export function planePoint(view: View, pointer: V2, anchor: V3, axis: V3): V3 | null {
	const { origin, direction } = ray(view, pointer);
	const denom = dot(direction, axis);
	if (Math.abs(denom) < 0.08) return null;
	return plus(origin, scale(direction, dot(minus(anchor, origin), axis) / denom));
}

export function ringVector(view: View, pointer: V2, anchor: V3, axis: V3): V3 | null {
	const at = planePoint(view, pointer, anchor, axis);
	if (!at) return null;
	const relative = minus(at, anchor);
	return length(relative) > 0.001 ? normalize(relative) : null;
}

export const ringDelta = (a: V3, b: V3, axis: V3) =>
	Math.atan2(dot(cross(a, b), axis), dot(a, b)) / radians;

export function circle(at: V3, right: V3, up: V3, radius: number, slices = 40): V3[] {
	return Array.from({ length: slices }, (_, i) => {
		const phase = (i * 2 * Math.PI) / slices;
		return plus(
			at,
			plus(scale(right, radius * Math.cos(phase)), scale(up, radius * Math.sin(phase)))
		);
	});
}

export function rotationRings(
	view: View,
	pivot: V3,
	directions: Basis,
	pixels = 56 * 1.28,
	padding = 14
) {
	const pixel = worldPerPixel(view, pivot);
	const center = project(view, pivot);
	let envelope = pixels;
	const inner = directions.map((axis) => {
		const reference = Math.abs(dot(axis, axes[1])) > 0.8 ? axes[0] : axes[1];
		const u = normalize(cross(axis, reference));
		const points = circle(pivot, u, cross(axis, u), pixels * pixel, 64);
		if (center)
			for (const point of points) {
				const at = project(view, point);
				if (at) envelope = Math.max(envelope, Math.hypot(at[0] - center[0], at[1] - center[1]));
			}
		return points;
	});
	// Leave room for both hit regions, even when perspective bulges an axis ring.
	const outer = circle(pivot, view.basis[0], view.basis[1], (envelope + padding) * pixel, 64);
	return { inner, outer };
}

/** Place an axis handle only when its projected separation is usable. */
export function axisHandle(
	view: View,
	anchor: V3,
	axis: V3,
	distance: number,
	minimumPixels = 8
): V3 | null {
	const point = plus(anchor, scale(axis, distance));
	const at = project(view, point);
	const center = project(view, anchor);
	return at && center && Math.hypot(at[0] - center[0], at[1] - center[1]) >= minimumPixels
		? point
		: null;
}

function screenDelta(start: V2, pointer: V2, [x, y]: V2) {
	return (
		((pointer[0] - start[0]) * x + (pointer[1] - start[1]) * y) / Math.max(0.08, x * x + y * y)
	);
}

/** Freeze the projection and return world distance measured from the initial pointer. */
export function axisDrag(view: View, start: V2, anchor: V3, axis: V3, point: V3) {
	const initial = axisCoordinate(view, start, anchor, axis);
	const at = project(view, point);
	const second = project(view, plus(point, axis));
	const projection: V2 = at && second ? [second[0] - at[0], second[1] - at[1]] : [0, 0];
	return (pointer: V2) => {
		if (initial !== null) {
			const next = axisCoordinate(view, pointer, anchor, axis);
			if (next !== null) return next - initial;
		}
		return screenDelta(start, pointer, projection);
	};
}

/** Freeze the initial ray-plane intersection and return the world translation on that plane. */
export function planeDrag(view: View, start: V2, anchor: V3, normal: V3) {
	const initial = planePoint(view, start, anchor, normal);
	if (!initial) return null;
	return (pointer: V2) => {
		const next = planePoint(view, pointer, anchor, normal);
		return next ? minus(next, initial) : null;
	};
}

/** Accumulate signed rotation in degrees, using the grab tangent for an edge-on ring. */
export function ringDrag(
	view: View,
	start: V2,
	pivot: V3,
	axis: V3,
	wire: readonly [V3, V3][],
	marker: V3
) {
	let last = ringVector(view, start, pivot, axis);
	let angle = 0;
	const a = project(view, marker);
	const b = project(view, plus(marker, axis));
	let tangent: V2 = a && b ? [b[0] - a[0], b[1] - a[1]] : [0, 0];
	if (!last) {
		let best = Infinity;
		for (const [from, to] of wire) {
			const p = project(view, from);
			const q = project(view, to);
			if (!p || !q) continue;
			const x = q[0] - p[0];
			const y = q[1] - p[1];
			const square = x * x + y * y;
			if (square < 0.1) continue;
			const t = clamp(((start[0] - p[0]) * x + (start[1] - p[1]) * y) / square, 0, 1);
			const distance = Math.hypot(start[0] - p[0] - t * x, start[1] - p[1] - t * y);
			if (distance < best) {
				best = distance;
				tangent = [(x * wire.length) / 360, (y * wire.length) / 360];
			}
		}
	}
	return (pointer: V2) => {
		if (!last) return screenDelta(start, pointer, tangent);
		const next = ringVector(view, pointer, pivot, axis);
		if (next) {
			angle += ringDelta(last, next, axis);
			last = next;
		}
		return angle;
	};
}
