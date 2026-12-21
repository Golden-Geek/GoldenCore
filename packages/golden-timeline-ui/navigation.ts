import { formatTimeValue } from 'golden_ui/time-value';

/** Editor coordinates in milliseconds. Each gesture retains its pointer-down viewport. */
export interface TimeView {
	start: number;
	end: number;
}

export function timeAt(view: TimeView, fraction: number) {
	return view.start + fraction * (view.end - view.start);
}

/** Freeze the drag scale and neighbors before any ripple edits change the viewport. */
export function markerMotion(
	view: TimeView,
	fps: number,
	times: readonly number[],
	original: number,
	rippleMode: boolean | undefined,
	alt: boolean
) {
	const ripple = rippleMode !== undefined && rippleMode !== alt;
	const span = view.end - view.start;
	let lower = view.start;
	let upper = view.end;
	// Undefined keeps ordinary marker lanes free to cross and coincide.
	if (rippleMode !== undefined) {
		for (const time of times) {
			if (time < original) lower = Math.max(lower, time + 1000 / fps);
			if (time > original && !ripple) upper = Math.min(upper, time - 1000 / fps);
		}
	}
	return {
		ripple,
		span,
		clamp: (time: number) => frameTime(Math.min(upper, Math.max(lower, time)), fps)
	};
}

export function zoomAt(
	view: TimeView,
	fraction: number,
	scale: number,
	duration: number,
	fps: number
): TimeView {
	const anchor = timeAt(view, fraction);
	const span = Math.min(duration, Math.max(1000 / fps, (view.end - view.start) * scale));
	const start = Math.min(duration - span, Math.max(0, anchor - span * fraction));
	return { start, end: start + span };
}

/** Pan in whole-sequence coordinates and zoom around the grabbed point within the window. */
export function overviewView(
	view: TimeView,
	anchorTime: number,
	deltaTime: number,
	scale: number,
	duration: number,
	fps: number
): TimeView {
	const originalSpan = view.end - view.start;
	const span = Math.min(duration, Math.max(1000 / fps, originalSpan * scale));
	const fraction = Math.min(1, Math.max(0, (anchorTime - view.start) / originalSpan));
	const start = Math.max(
		0,
		Math.min(duration - span, view.start + fraction * (originalSpan - span) + deltaTime)
	);
	return { start, end: start + span };
}

/** Targets are sorted once per gesture and exclude the items being dragged. */
export function snapTime(time: number, targets: readonly number[], tolerance: number): number {
	let low = 0,
		high = targets.length;
	while (low < high) {
		const middle = Math.floor((low + high) / 2);
		if (targets[middle] < time) low = middle + 1;
		else high = middle;
	}
	const left = targets[low - 1] ?? -Infinity;
	const right = targets[low] ?? Infinity;
	const nearest = time - left <= right - time ? left : right;
	return Math.abs(nearest - time) <= tolerance ? nearest : time;
}

export interface RulerTick {
	time: number;
	label: string;
	opacity: number;
	major: boolean;
}

export function frameTime(time: number, fps: number) {
	return Math.round((time * fps) / 1000) * (1000 / fps);
}

function fade(spacing: number, from: number, to: number) {
	const t = Math.max(0, Math.min(1, (spacing - from) / (to - from)));
	return t * t * (3 - 2 * t);
}

export function rulerTicks(view: TimeView, width: number, fps: number): RulerTick[] {
	const pixels = width / (view.end - view.start);
	if (!(pixels > 0 && Number.isFinite(pixels) && fps > 0)) return [];
	const ticks = new Map<number, RulerTick>();
	// Each coarse interval is a multiple of the previous one. Its labels keep
	// their opacity as finer subdivisions appear around them.
	const intervals = [1000, 5000, 15000, 30000, 60000, 300000, 900000, 1800000, 3600000];
	while (intervals[intervals.length - 1] * pixels < 80) {
		intervals.push(intervals[intervals.length - 1] * 2);
	}
	for (const interval of intervals) {
		const opacity = fade(interval * pixels, 30, 65);
		if (!opacity) continue;
		for (let i = Math.ceil(view.start / interval); i <= Math.floor(view.end / interval); i++) {
			const time = i * interval;
			const minute = time % 60000 === 0;
			ticks.set(time, {
				time,
				label: minute ? String(time / 60000) + '\u2032' : String((time / 1000) % 60),
				major: minute,
				opacity
			});
		}
	}
	const frame = 1000 / fps;
	const opacity = fade(frame * pixels, 34, 68);
	if (opacity) {
		for (let i = Math.ceil(view.start / frame); i <= Math.floor(view.end / frame); i++) {
			const time = i * frame;
			const gap = Math.abs(time - Math.round(time / 1000) * 1000) * pixels;
			const alpha = opacity * fade(gap, 18, 38);
			if (alpha)
				ticks.set(time, {
					time,
					label: String(i - Math.ceil(Math.floor(time / 1000) * fps)),
					major: false,
					opacity: alpha
				});
		}
	}
	return [...ticks.values()].sort((a, b) => a.time - b.time);
}

export function pixelAlignedOffset(fraction: number, width: number, ratio: number) {
	return Math.round(fraction * width * ratio) / ratio + 'px';
}

export function pixelAlignedWidth(ratio: number) {
	return Math.max(1, Math.round(ratio)) / ratio + 'px';
}

export function displayTime(ms: number): string {
	return formatTimeValue(Math.max(0, ms), 'ms');
}
