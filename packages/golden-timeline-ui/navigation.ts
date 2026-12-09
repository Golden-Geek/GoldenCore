/** Editor coordinates in milliseconds. Each gesture retains its pointer-down viewport. */
export interface TimeView {
	start: number;
	end: number;
}

export function timeAt(view: TimeView, fraction: number) {
	return view.start + fraction * (view.end - view.start);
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

export function rulerTicks(view: TimeView, width: number, fps: number): RulerTick[] {
	const span = view.end - view.start;
	if (!(span > 0 && width > 0 && fps > 0)) return [];
	const pixelsPerMs = width / span;
	const steps = [1, 2, 5, 10]
		.map((frames) => (frames * 1000) / fps)
		.concat([1000, 2000, 5000, 10000, 30000, 60000, 120000, 300000, 600000, 1800000, 3600000])
		.sort((a, b) => a - b);
	let step = steps.find((value) => value * pixelsPerMs >= 19) ?? 3600000;
	while (step * pixelsPerMs < 19) step *= 2;
	const byTime = new Map<number, RulerTick>();
	function ticks(
		interval: number,
		label: (time: number) => string,
		opacity: number,
		major: boolean
	) {
		const last = Math.floor(view.end / interval);
		for (let i = Math.ceil(view.start / interval); i <= last; i++) {
			const time = i * interval;
			byTime.set(Math.round(time * 1000), { time, label: label(time), opacity, major });
		}
	}
	const opacity = Math.min(1, Math.max(0, (step * pixelsPerMs - 18) / 28));
	const frames = step < 1000;
	ticks(
		step,
		(t) => (frames ? String(Math.round((t * fps) / 1000)) : String(Math.round(t / 1000) % 60)),
		opacity,
		false
	);
	if (frames && 1000 * pixelsPerMs >= 35)
		ticks(1000, (t) => String((t / 1000) % 60) + 's', 1, true);
	let minutes = 60000;
	while (minutes * pixelsPerMs < 45) minutes *= 2;
	ticks(minutes, (t) => String(t / 60000) + '′', 1, true);
	return [...byTime.values()].sort((a, b) => a.time - b.time);
}

export function displayTime(ms: number): string {
	const whole = Math.max(0, Math.floor(ms));
	const seconds = Math.floor(whole / 1000);
	return (
		String(Math.floor(seconds / 60)) +
		':' +
		String(seconds % 60).padStart(2, '0') +
		'.' +
		String(whole % 1000).padStart(3, '0')
	);
}
