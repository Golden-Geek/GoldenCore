<script lang="ts">
	import { onDestroy, type Snippet } from 'svelte';
	import RenameField from './RenameField.svelte';
	import { frameTime, snapTime, type TimeView } from './navigation';
	import { blockLengthAt, boundBlockTiming, type BlockTiming } from './block-timing';
	type Handle = 'move' | 'left' | 'right' | 'fadeIn' | 'fadeOut';
	let {
		timing,
		sourceDuration,
		filmstrip,
		view,
		label,
		targets,
		width,
		magnet,
		fps = 60,
		selected,
		onselect,
		onrename,
		onpreview,
		onedit
	}: {
		timing: BlockTiming;
		sourceDuration?: number;
		filmstrip?: Snippet<[BlockTiming]>;
		view: TimeView;
		label: string;
		width: number;
		targets: readonly number[];
		magnet: boolean;
		fps?: number;
		selected: boolean;
		onselect: () => void;
		onrename?: (value: string) => void;
		/** Transient layout only, with null when the gesture ends. */
		onpreview?: (next: BlockTiming | null) => void;
		onedit: (next: BlockTiming) => void;
	} = $props();
	let gesture: {
		id: number;
		x: number;
		handle: Handle;
		initial: BlockTiming;
		scale: number;
		moved: boolean;
	} | null = null;
	let renaming = $state(false);
	let preview = $state<BlockTiming | null>(null);
	let dragging = $state<Handle | null>(null);
	const value = $derived(preview ?? boundBlockTiming(timing, sourceDuration, fps));
	const fadeIn = $derived(
		value.length > 0 ? Math.min((value.fadeIn / value.length) * 100, 100) : 0
	);
	const fadeOut = $derived(
		value.length > 0 ? Math.min((value.fadeOut / value.length) * 100, 100) : 0
	);
	const clipWidth = $derived((width * value.length) / (view.end - view.start));
	// If the two handles line up, give the outgoing one its own hit area.
	const lowerFadeOut = $derived(
		Math.abs(
			Math.max(6, Math.min(clipWidth - 6, (clipWidth * fadeIn) / 100)) -
				Math.max(6, Math.min(clipWidth - 6, (clipWidth * (100 - fadeOut)) / 100))
		) < 12
	);

	function begin(event: PointerEvent, handle: Handle) {
		if (gesture || event.button !== 0 || !width) return;
		event.stopPropagation();
		(event.currentTarget as HTMLElement).setPointerCapture(event.pointerId);
		gesture = {
			id: event.pointerId,
			x: event.clientX,
			handle,
			initial: { ...value },
			scale: (view.end - view.start) / width,
			moved: false
		};
		dragging = handle;
		onselect();
	}
	function move(event: PointerEvent) {
		if (!gesture || gesture.id !== event.pointerId) return;
		const { initial, handle, scale } = gesture;
		const delta = (event.clientX - gesture.x) * scale;
		if (!gesture.moved && Math.abs(event.clientX - gesture.x) < 2) return;
		gesture.moved = true;
		const snap = (t: number) => (magnet ? snapTime(t, targets, scale * 7) : t);
		const next = { ...initial };
		const end = initial.start + initial.length;
		if (handle === 'move') {
			const start = initial.start + delta;
			const left = snapTime(start, targets, Infinity) - start;
			const right = snapTime(end + delta, targets, Infinity) - (end + delta);
			const adjustment = Math.abs(left) <= Math.abs(right) ? left : right;
			next.start = Math.max(
				0,
				start + (magnet && Math.abs(adjustment) <= scale * 7 ? adjustment : 0)
			);
		} else if (handle === 'left') {
			next.start = Math.max(
				0,
				initial.start - initial.offset,
				Math.min(end - 1000 / fps, snap(initial.start + delta))
			);
			next.offset = initial.offset + next.start - initial.start;
			next.length = end - next.start;
		} else if (handle === 'right')
			next.length = Math.max(1000 / fps, snap(end + delta) - initial.start);
		else if (handle === 'fadeIn')
			next.fadeIn = Math.max(0, Math.min(initial.length, initial.fadeIn + delta));
		else next.fadeOut = Math.max(0, Math.min(initial.length, initial.fadeOut - delta));
		for (const field of Object.keys(next) as (keyof BlockTiming)[])
			next[field] = frameTime(next[field], fps);
		next.length = Math.min(next.length, blockLengthAt(next.offset, sourceDuration, fps));
		preview = next;
		onpreview?.(next);
	}
	function finish(event: PointerEvent) {
		if (!gesture || gesture.id !== event.pointerId) return;
		move(event);
		const next = preview;
		cancel();
		if (next) onedit(next);
	}
	function cancel() {
		gesture = null;
		dragging = null;
		if (preview) onpreview?.(null);
		preview = null;
	}
	onDestroy(cancel);
	const fields: readonly Handle[] = ['left', 'right', 'fadeIn', 'fadeOut'];
	const names = {
		left: 'Trim start',
		right: 'Trim end',
		fadeIn: 'Fade in',
		fadeOut: 'Fade out',
		move: 'Move'
	};
</script>

<div
	class="block"
	class:selected
	style:left={((value.start - view.start) / (view.end - view.start)) * 100 + '%'}
	style:width={(value.length / (view.end - view.start)) * 100 + '%'}
	onpointermove={move}
	onpointerup={finish}
	onpointercancel={cancel}
	onlostpointercapture={cancel}
	role="group"
	aria-label={label}>
	{@render filmstrip?.(value)}
	{#if fadeIn > 0 || fadeOut > 0}
		<svg class="fade-areas" viewBox="0 0 100 100" preserveAspectRatio="none" aria-hidden="true">
			{#if fadeIn > 0}
				<polygon points={`0,0 ${fadeIn},0 0,100`} />
				<line x1="0" y1="100" x2={fadeIn} y2="0" vector-effect="non-scaling-stroke" />
			{/if}
			{#if fadeOut > 0}
				<polygon points={`${100 - fadeOut},0 100,0 100,100`} />
				<line x1="100" y1="100" x2={100 - fadeOut} y2="0" vector-effect="non-scaling-stroke" />
			{/if}
		</svg>
	{/if}
	{#if renaming && onrename}
		<div class="rename-block">
			<RenameField label="Block name" value={label} onclose={() => (renaming = false)} {onrename} />
		</div>
	{:else}
		<button
			class="body"
			title={label}
			onpointerdown={(e) => begin(e, 'move')}
			onclick={onselect}
			ondblclick={(event) => {
				const text = event.currentTarget
					.querySelector('[data-block-label]')
					?.getBoundingClientRect();
				if (
					onrename &&
					text &&
					event.clientX >= text.left &&
					event.clientX <= text.right &&
					event.clientY >= text.top &&
					event.clientY <= text.bottom
				) {
					event.stopPropagation();
					renaming = true;
				}
			}}
			onkeydown={(event) => {
				if (event.key === 'F2' && onrename) {
					event.preventDefault();
					renaming = true;
				}
			}}><span data-block-label>{label}</span></button>
	{/if}
	{#each fields as handle}
		<button
			class={'handle ' + handle}
			class:dragging={dragging === handle}
			class:lower={handle === 'fadeOut' && lowerFadeOut}
			aria-label={names[handle]}
			title={names[handle]}
			style:left={handle === 'fadeIn'
				? `clamp(0px, calc(${fadeIn}% - 6px), calc(100% - 12px))`
				: undefined}
			style:right={handle === 'fadeOut'
				? `clamp(0px, calc(${fadeOut}% - 6px), calc(100% - 12px))`
				: undefined}
			onpointerdown={(e) => begin(e, handle)}></button>
	{/each}
</div>

<style>
	.block {
		position: absolute;
		top: 3px;
		bottom: 3px;
		min-width: 2px;
		box-sizing: border-box;
		border: 1px solid #718c98;
		border-radius: 5px;
		background: #3a525c;
		overflow: hidden;
		touch-action: none;
	}
	.block.selected {
		z-index: 1;
		outline: 1px solid #edc680;
		outline-offset: -1px;
	}
	button {
		border: 0;
		color: inherit;
		touch-action: none;
	}
	.fade-areas {
		position: absolute;
		inset: 0;
		width: 100%;
		height: 100%;
		pointer-events: none;
		fill: rgb(0 0 0 / 48%);
		stroke: none;
	}
	.fade-areas line {
		stroke: rgb(255 255 255 / 62%);
	}
	.body {
		position: relative;
		width: 100%;
		height: 100%;
		padding: 0 10px;
		text-align: left;
		background: transparent;
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
		cursor: grab;
	}
	.rename-block {
		position: absolute;
		z-index: 1;
		inset: 3px;
	}
	.handle {
		position: absolute;
		width: 6px;
		bottom: 0;
		top: 0;
		padding: 0;
		background: transparent;
		cursor: ew-resize;
	}
	.left {
		left: 0;
	}
	.right {
		right: 0;
	}
	.fadeIn,
	.fadeOut {
		top: 0;
		height: 12px;
		width: 12px;
		bottom: auto;
		z-index: 2;
		cursor: ew-resize;
	}
	.fadeOut.lower {
		top: 12px;
	}
	.fadeIn::after,
	.fadeOut::after {
		content: '';
		position: absolute;
		inset: 1px;
		background: #e7eef0;
		pointer-events: none;
	}
	.fadeIn::after {
		clip-path: polygon(0 0, 100% 0, 0 100%);
	}
	.fadeOut::after {
		clip-path: polygon(0 0, 100% 0, 100% 100%);
	}
	:is(.fadeIn, .fadeOut):is(:hover, :focus-visible, .dragging) {
		background: rgb(18 21 24 / 80%);
		outline: 1px solid var(--accent-color, #edc680);
		outline-offset: -1px;
	}
	:is(.fadeIn, .fadeOut):is(:hover, :focus-visible, .dragging)::after {
		background: var(--accent-color, #edc680);
	}
</style>
