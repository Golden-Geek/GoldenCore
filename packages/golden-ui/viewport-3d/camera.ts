import {
	clamp,
	cross,
	dot,
	length,
	minus,
	plus,
	scale,
	wrap,
	type Basis,
	type V2,
	type V3,
	type V4
} from './vector.ts';

export const DEFAULT_VERTICAL_FOV = 48;
export const NEAR_PLANE = 0.05;
const fieldSlope = (fov: number) => Math.tan((fov * Math.PI) / 360);

export interface Orbit {
	target: V3;
	yaw: number;
	pitch: number;
	distance: number;
	orthographic: number;
}

export const smooth = (t: number) => t * t * (3 - 2 * t);

export function cameraTransition(from: Orbit, to: Orbit, progress: number): Orbit {
	if (progress >= 1) return to;
	const mix = (a: number, b: number, t: number) => a + (b - a) * t;
	const t = smooth(clamp(progress, 0, 1));
	const yawDelta = wrap(to.yaw - from.yaw, 2 * Math.PI);
	return {
		target: plus(from.target, scale(minus(to.target, from.target), t)),
		distance: Math.exp(mix(Math.log(from.distance), Math.log(to.distance), t)),
		yaw: from.yaw + yawDelta * t,
		pitch: mix(from.pitch, to.pitch, t),
		orthographic: mix(from.orthographic, to.orthographic, t)
	};
}

export interface View {
	eye: V3;
	basis: Basis;
	slope: number;
	offset: number;
	viewport: V2;
}
/** Build a view in logical pixels. Supply a positive aperture and a vertical field of view in degrees. */
export function camera(orbit: Orbit, viewport: V2, verticalFov = DEFAULT_VERTICAL_FOV): View {
	const { pitch, yaw, distance, target, orthographic } = orbit;
	const direction: V3 = [
		Math.sin(yaw) * Math.cos(pitch),
		Math.sin(pitch),
		Math.cos(yaw) * Math.cos(pitch)
	];
	const forward = scale(direction, -1);
	// Yaw still defines screen right when viewing the exact top or bottom pole.
	const right: V3 = [-Math.cos(yaw), 0, Math.sin(yaw)];
	// Dolly away and narrow the lens together, keeping the target plane at the same size.
	// Once the lens is very long, complete the move to exactly parallel rays without
	// moving the eye infinitely far or changing magnification at the handoff.
	const eyeDistance = distance * 16 ** orthographic;
	const halfHeight = distance * fieldSlope(verticalFov);
	const parallel = smooth(clamp(5 * orthographic - 4, 0, 1));
	return {
		eye: plus(target, scale(direction, eyeDistance)),
		basis: [right, cross(forward, right), forward],
		slope: ((1 - parallel) * halfHeight) / eyeDistance,
		offset: parallel * halfHeight,
		viewport
	};
}

/**
 * Wheel notches often arrive as pixel-mode events on Chromium. Where available, the
 * legacy delta reports plus or minus 120 for a hardware notch. Fractional/small precision input
 * keeps its existing immediate behavior, including touchpad pinch (Ctrl+wheel).
 */
export function wheelZoom(
	event: Pick<WheelEvent, 'deltaMode' | 'deltaY' | 'ctrlKey'> & { wheelDeltaY?: number },
	height: number
) {
	const { deltaMode, deltaY, wheelDeltaY, ctrlKey } = event;
	const units = deltaMode === 1 ? 18 : deltaMode === 2 ? height : 1;
	const pixels = clamp(deltaY * units, -400, 400);
	const notched =
		!ctrlKey &&
		(deltaMode !== 0 ||
			(Number.isInteger(deltaY) &&
				Math.abs(deltaY) >= 48 &&
				(wheelDeltaY == null || (wheelDeltaY !== 0 && wheelDeltaY % 120 === 0))));
	return { logDelta: pixels * 0.0016, notched };
}

/** Return a point in the view's logical pixels, or null behind the near plane. */
export function project(view: View, point: V3): V2 | null {
	const [w, h] = view.viewport;
	const relative = minus(point, view.eye);
	const depth = dot(relative, view.basis[2]);
	if (depth < NEAR_PLANE - 1e-8) return null;
	const factor = h / (2 * (view.slope * depth + view.offset));
	return [
		w / 2 + dot(relative, view.basis[0]) * factor,
		h / 2 - dot(relative, view.basis[1]) * factor
	];
}

export function visibleSegment(view: View, a: V3, b: V3): [V3, V3] | null {
	const da = dot(minus(a, view.eye), view.basis[2]);
	const db = dot(minus(b, view.eye), view.basis[2]);
	if (da < NEAR_PLANE && db < NEAR_PLANE) return null;
	if (da < NEAR_PLANE) a = plus(a, scale(minus(b, a), (NEAR_PLANE - da) / (db - da)));
	else if (db < NEAR_PLANE) b = plus(b, scale(minus(a, b), (NEAR_PLANE - db) / (da - db)));
	return [a, b];
}

export function segment(view: View, a: V3, b: V3): [V2, V2] | null {
	const visible = visibleSegment(view, a, b);
	if (!visible) return null;
	const start = project(view, visible[0]),
		end = project(view, visible[1]);
	return start && end ? [start, end] : null;
}

export const ray = (view: View, [x, y]: V2) => {
	const [w, h] = view.viewport;
	const screen = plus(
		scale(view.basis[0], ((x - w / 2) * 2) / h),
		scale(view.basis[1], ((h / 2 - y) * 2) / h)
	);
	return {
		origin: plus(view.eye, scale(screen, view.offset)),
		direction: plus(view.basis[2], scale(screen, view.slope))
	};
};

export function worldPerPixel(view: View, point: V3) {
	return (
		(2 *
			(view.slope * Math.max(NEAR_PLANE, dot(minus(point, view.eye), view.basis[2])) +
				view.offset)) /
		view.viewport[1]
	);
}

export function frameAll(
	orbit: Orbit,
	bounds: { center: V3; radius: number }[],
	aspect: number,
	verticalFov = DEFAULT_VERTICAL_FOV
): Orbit {
	if (!bounds.length) return orbit;
	const lower = [...bounds[0].center] as V3;
	const upper = [...lower] as V3;
	for (const { center, radius } of bounds)
		for (let i = 0; i < 3; i++) {
			lower[i] = Math.min(lower[i], center[i] - radius);
			upper[i] = Math.max(upper[i], center[i] + radius);
		}
	const target = scale(plus(lower, upper), 0.5);
	const radius = bounds.reduce(
		(largest, { center, radius }) => Math.max(largest, length(minus(center, target)) + radius),
		0
	);
	return frame(orbit, target, radius, aspect, verticalFov);
}

export function frame(
	orbit: Orbit,
	target: V3,
	radius: number,
	aspect: number,
	verticalFov = DEFAULT_VERTICAL_FOV
): Orbit {
	const fit = fieldSlope(verticalFov) * Math.min(1, aspect);
	return { ...orbit, target, distance: clamp((Math.max(0.35, radius) / fit) * 1.65, 1.8, 1500) };
}

/** Turn from a pointer-down pose, blending out of a snapped orthographic projection. */
export function orbitByPixels(initial: Orbit, [dx, dy]: V2, viewport: V2): Orbit {
	const sensitivity = 3.6 / viewport[1];
	const pitch = clamp(initial.pitch + dy * sensitivity, -Math.PI / 2, Math.PI / 2);
	const yaw = initial.yaw + dx * sensitivity;
	const departure = Math.acos(
		clamp(
			Math.sin(initial.pitch) * Math.sin(pitch) +
				Math.cos(initial.pitch) * Math.cos(pitch) * Math.cos(yaw - initial.yaw),
			-1,
			1
		)
	);
	return {
		...initial,
		yaw,
		pitch,
		orthographic: initial.orthographic * (1 - smooth(clamp(departure / 0.12, 0, 1)))
	};
}

/** Slide the target in its camera plane using the pointer-down aperture and pose. */
export function panByPixels(
	initial: Orbit,
	[dx, dy]: V2,
	viewport: V2,
	verticalFov = DEFAULT_VERTICAL_FOV
): Orbit {
	const view = camera(initial, viewport, verticalFov);
	const units = worldPerPixel(view, initial.target);
	return {
		...initial,
		target: plus(
			initial.target,
			plus(scale(view.basis[0], -dx * units), scale(view.basis[1], dy * units))
		)
	};
}

/** Apply a dolly delta in logarithmic distance, preserving bounds for accumulated wheel events. */
export function zoomLogDistance(base: number, delta: number, min = 0.35, max = 1600) {
	return clamp(base + delta, Math.log(min), Math.log(max));
}

/** WGSL float4 rows for the eye and slope, right and offset, up and width, and forward and height. */
export function projectionRows({
	eye,
	basis: [right, up, forward],
	slope,
	offset,
	viewport
}: View): [V4, V4, V4, V4] {
	return [
		[...eye, slope],
		[...right, offset],
		[...up, viewport[0]],
		[...forward, viewport[1]]
	];
}
