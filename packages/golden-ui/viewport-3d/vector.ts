export type V3 = [number, number, number];
export type V2 = [number, number];
export type V4 = [number, number, number, number];
export type Axis = 0 | 1 | 2;
export type Basis = [right: V3, up: V3, forward: V3];
export const origin: V3 = [0, 0, 0];
export const axes: [V3, V3, V3] = [
	[1, 0, 0],
	[0, 1, 0],
	[0, 0, 1]
];

export const radians = Math.PI / 180;
export const clamp = (x: number, min: number, max: number) => Math.max(min, Math.min(max, x));
export const plus = (a: V3, b: V3): V3 => [a[0] + b[0], a[1] + b[1], a[2] + b[2]];
export const minus = (a: V3, b: V3): V3 => [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
export const scale = (a: V3, s: number): V3 => [a[0] * s, a[1] * s, a[2] * s];
export const dot = (a: V3, b: V3) => a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
export const cross = (a: V3, b: V3): V3 => [
	a[1] * b[2] - a[2] * b[1],
	a[2] * b[0] - a[0] * b[2],
	a[0] * b[1] - a[1] * b[0]
];
export const length = (a: V3) => Math.hypot(...a);
export const normalize = (a: V3) => scale(a, 1 / (length(a) || 1));
export const turn = (v: V3, axis: V3, c: number, s: number) =>
	plus(plus(scale(v, c), scale(cross(axis, v), s)), scale(axis, dot(axis, v) * (1 - c)));

export const wrap = (delta: number, turn: number) => delta - turn * Math.round(delta / turn);
