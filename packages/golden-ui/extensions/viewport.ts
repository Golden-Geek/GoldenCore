import type { ExtensionPanelConnection } from './panel';

const frameInterval = 100;

/** Place the app-rendered image in an editor's viewport and suspend pulls while it is hidden. */
export function attachExtensionViewport(
	connection: ExtensionPanelConnection,
	image: HTMLImageElement
) {
	let generation = 0;
	let target: string | undefined;
	let visible = false;
	let tag: string | undefined;
	let objectUrl: string | undefined;
	let timer: ReturnType<typeof setTimeout> | undefined;
	let running = false;

	function invalidate(clearImage: boolean) {
		generation++;
		clearTimeout(timer);
		timer = undefined;
		if (clearImage) {
			if (objectUrl) URL.revokeObjectURL(objectUrl);
			objectUrl = tag = undefined;
			image.removeAttribute('src');
			image.parentElement?.style.removeProperty('--frame-aspect');
		}
		schedule();
	}

	function schedule() {
		if (visible && target && !running && timer === undefined)
			timer = setTimeout(() => {
				timer = undefined;
				void pull();
			}, frameInterval);
	}

	async function pull() {
		const requested = generation;
		running = true;
		let nextUrl: string | undefined;
		try {
			const frame = await connection.pullFrame(tag);
			if (requested !== generation || !frame) return;
			nextUrl = URL.createObjectURL(frame.image);
			const decoded = new Image();
			decoded.src = nextUrl;
			await decoded.decode();
			if (requested !== generation) return;
			image.src = nextUrl;
			image.parentElement?.style.setProperty(
				'--frame-aspect',
				String(frame.extent.width / frame.extent.height)
			);
			if (objectUrl) URL.revokeObjectURL(objectUrl);
			objectUrl = nextUrl;
			nextUrl = undefined;
			tag = frame.tag;
		} catch {
			// A temporary renderer or decode failure leaves the last frame visible.
		} finally {
			if (nextUrl) URL.revokeObjectURL(nextUrl);
			running = false;
			schedule();
		}
	}

	const unobserveTarget = connection.observeTarget((active) => {
		if (active?.uuid === target) return;
		target = active?.uuid;
		invalidate(true);
	});
	const unobserveVisibility = connection.observeVisibility((next) => {
		if (next === visible) return;
		visible = next;
		invalidate(false);
	});
	window.addEventListener(
		'pagehide',
		() => {
			unobserveTarget();
			unobserveVisibility();
			visible = false;
			invalidate(true);
		},
		{ once: true }
	);
}

export type Point = [x: number, y: number, pressure: number];

export const unit = (value: number) => Math.min(1, Math.max(0, value));

export function pointerSamples(
	canvas: HTMLCanvasElement,
	event: PointerEvent,
	releasePressure?: number
): Point[] {
	const bounds = canvas.getBoundingClientRect();
	const batch = event.getCoalescedEvents?.();
	return (batch?.length ? batch : [event]).map((sample) => [
		unit((sample.clientX - bounds.left) / bounds.width),
		unit((sample.clientY - bounds.top) / bounds.height),
		sample.pointerType === 'mouse' ? 1 : unit(releasePressure ?? sample.pressure)
	]);
}
