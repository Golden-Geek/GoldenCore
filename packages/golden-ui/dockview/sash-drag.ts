/** Dockview ends a sash drag on pointerup or pointercancel. A release delivered to
 * another app may produce neither event in this document. */
export function observeDockSashDrag(root: HTMLElement): () => void {
	const document = root.ownerDocument;
	const window = document.defaultView;
	if (!window) return () => {};
	let active: { sash: Element; pointerId: number; listeners: AbortController } | null = null;

	function finish() {
		const drag = active;
		active = null;
		drag?.listeners.abort();
		return drag;
	}
	function cancel() {
		const drag = finish();
		if (!drag) return;
		(drag.sash.isConnected ? drag.sash : document).dispatchEvent(
			new PointerEvent('pointercancel', {
				bubbles: true,
				pointerId: drag.pointerId,
				pointerType: 'mouse'
			})
		);
	}
	const start = (event: PointerEvent) => {
		if (event.pointerType !== 'mouse' || event.button !== 0 || !event.isPrimary) return;
		if (!(event.target instanceof Element)) return;
		const sash = event.target.closest('.dv-sash:not(.dv-disabled)');
		if (!sash || !root.contains(sash)) return;
		cancel();
		const listeners = new AbortController();
		active = { sash, pointerId: event.pointerId, listeners };
		const { signal } = listeners;
		const end = (event: PointerEvent) => {
			if (event.pointerId === active?.pointerId) finish();
		};
		window.addEventListener('pointerup', end, { capture: true, signal });
		window.addEventListener('pointercancel', end, { capture: true, signal });
		window.addEventListener(
			'pointermove',
			(event) => {
				// Check before Dockview's document listener can apply this stale movement.
				if (event.pointerType === 'mouse' && !(event.buttons & 1)) cancel();
			},
			{ capture: true, signal }
		);
		window.addEventListener('blur', cancel, { signal });
		document.addEventListener(
			'visibilitychange',
			() => {
				if (document.hidden) cancel();
			},
			{ signal }
		);
	};
	root.addEventListener('pointerdown', start, true);
	return () => {
		root.removeEventListener('pointerdown', start, true);
		cancel();
	};
}
