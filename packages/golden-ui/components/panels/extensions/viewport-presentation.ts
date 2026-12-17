import type { ExtensionViewportBounds } from '../../../generated/extension_contracts/ExtensionViewportBounds';
import type { ExtensionViewportDelivery } from '../../../generated/extension_contracts/ExtensionViewportDelivery';
import type { ExtensionViewportFrame } from '../../../generated/extension_contracts/ExtensionViewportFrame';
import type { ExtensionViewportInput } from '../../../generated/extension_contracts/ExtensionViewportInput';
import type { ViewPoint } from '../../viewport/geometry';

const MAX_OVERLAYS = 64;
const MAX_TOOLS = 16;
const MAX_PACKET = 16384;
export const MAX_INPUT_BATCH = 32;
const MAX_QUEUED_INPUT = 64;

function exact(value: unknown, keys: string[]): value is Record<string, unknown> {
	return (
		value !== null &&
		typeof value === 'object' &&
		!Array.isArray(value) &&
		Object.keys(value).length === keys.length &&
		keys.every((key) => Object.hasOwn(value, key))
	);
}

const normalized = (n: unknown): n is number => typeof n === 'number' && n >= 0 && n <= 1;

function bounds(value: unknown): value is ExtensionViewportBounds {
	return (
		exact(value, ['x', 'y', 'width', 'height']) &&
		normalized(value.x) &&
		normalized(value.y) &&
		normalized(value.width) &&
		normalized(value.height) &&
		value.width > 0 &&
		value.height > 0 &&
		value.x + value.width <= 1 &&
		value.y + value.height <= 1
	);
}

/** Treat worker results as untrusted display data before they can become hit rules or styles. */
export function readViewportFrame(payload: string): ExtensionViewportFrame | null {
	if (payload.length > MAX_PACKET) return null;
	let frame: unknown;
	try {
		frame = JSON.parse(payload);
	} catch {
		return null;
	}
	if (
		!exact(frame, ['text', 'aspect', 'overlays', 'tools', 'defaultTool']) ||
		typeof frame.text !== 'string' ||
		frame.text.length > 4096 ||
		typeof frame.aspect !== 'number' ||
		frame.aspect < 0.125 ||
		frame.aspect > 8 ||
		!Array.isArray(frame.overlays) ||
		frame.overlays.length > MAX_OVERLAYS ||
		!Array.isArray(frame.tools) ||
		frame.tools.length > MAX_TOOLS
	)
		return null;
	for (const overlay of frame.overlays) {
		if (
			!exact(overlay, ['bounds', 'tone']) ||
			!bounds(overlay.bounds) ||
			(overlay.tone !== 'accent' && overlay.tone !== 'muted' && overlay.tone !== 'warning')
		)
			return null;
	}
	const ids = new Set<string>();
	for (const tool of frame.tools) {
		if (
			!exact(tool, ['id', 'label', 'hit', 'delivery']) ||
			typeof tool.id !== 'string' ||
			!/^[a-z][a-z0-9_-]{0,63}$/.test(tool.id) ||
			ids.has(tool.id) ||
			typeof tool.label !== 'string' ||
			!tool.label.trim() ||
			tool.label.length > 80 ||
			!bounds(tool.hit) ||
			(tool.delivery !== 'latest' && tool.delivery !== 'stroke')
		)
			return null;
		ids.add(tool.id);
	}
	if (
		frame.defaultTool !== null &&
		(typeof frame.defaultTool !== 'string' || !ids.has(frame.defaultTool))
	)
		return null;
	return frame as ExtensionViewportFrame;
}

export function hitViewportTool(
	frame: ExtensionViewportFrame,
	selected: string | null,
	point: ViewPoint
) {
	const contains = ({ x, y, width, height }: ExtensionViewportBounds) =>
		point.x >= x && point.x <= x + width && point.y >= y && point.y <= y + height;
	return (
		frame.tools.find((tool) => tool.id === selected && contains(tool.hit)) ??
		frame.tools.find((tool) => tool.id === frame.defaultTool && contains(tool.hit))
	);
}

/** Normalize hardware force without changing full-strength mouse marks. */
export function viewportPressure(event: Pick<PointerEvent, 'pointerType' | 'pressure'>): number {
	if (event.pointerType === 'mouse') return 1;
	return Number.isFinite(event.pressure) ? Math.max(0, Math.min(1, event.pressure)) : 0;
}

/** Bound work waiting behind the single Worker call. Reserve room for a captured gesture to end. */
export function createViewportInputQueue() {
	const waiting: ExtensionViewportInput[] = [];
	return {
		push(input: ExtensionViewportInput, delivery: ExtensionViewportDelivery): boolean {
			const previous = waiting.at(-1);
			if (
				delivery === 'latest' &&
				input.phase === 'move' &&
				previous?.phase === 'move' &&
				previous.gesture === input.gesture
			) {
				waiting[waiting.length - 1] = input;
				return true;
			}
			const limit =
				input.phase === 'end' || input.phase === 'cancel' ? MAX_QUEUED_INPUT : MAX_QUEUED_INPUT - 1;
			if (waiting.length >= limit) return false;
			waiting.push(input);
			return true;
		},
		take: () => waiting.splice(0, MAX_INPUT_BATCH),
		clear: () => {
			waiting.length = 0;
		}
	};
}
