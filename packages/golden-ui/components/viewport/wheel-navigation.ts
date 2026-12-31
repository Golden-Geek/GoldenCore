type ViewportWheel = Pick<
	WheelEvent,
	'ctrlKey' | 'shiftKey' | 'deltaMode' | 'deltaX' | 'deltaY'
> & {
	wheelDeltaY?: number;
	momentum?: boolean;
};

/** WheelEvent has no device type. Chromium exposes whole detents on the legacy axis. */
export function wheelZoomDelta(event: ViewportWheel, pixelRatio = 1): number | null {
	if (event.ctrlKey || event.shiftKey) return event.deltaY || event.deltaX;
	if (event.deltaX || !event.deltaY || event.momentum) return null;
	if (event.deltaMode !== 0 || event.wheelDeltaY === undefined) return event.deltaY;
	// Blink scales and truncates these legacy ticks at fractional display scaling.
	const magnitude = Math.abs(event.wheelDeltaY) * pixelRatio;
	const detents = Math.round(magnitude / 120);
	return detents > 0 && Math.abs(magnitude - 120 * detents) < pixelRatio ? event.deltaY : null;
}
