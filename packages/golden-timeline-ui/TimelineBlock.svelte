<script lang="ts">
	import { onDestroy, type Snippet } from 'svelte';
	import RenameField from './RenameField.svelte';
	import type { TimeView } from './navigation';
	import {
		boundBlockTiming,
		dragBlockTiming,
		type BlockHandle as Handle,
		type BlockTiming
	} from './block-timing';
	let {
		timing,
		sourceDuration,
		timelineDuration,
		filmstrip,
		view,
		label,
		labelIcon,
		targets,
		width,
		magnet,
		fps = 60,
		selected,
		onselect,
		onrename,
		ondoubleclick,
		onpreview,
		oneditgesture,
		onedit
	}: {
		timing: BlockTiming;
		sourceDuration?: number;
		timelineDuration?: number;
		filmstrip?: Snippet<[BlockTiming]>;
		view: TimeView;
		label: string;
		labelIcon?: string;
		width: number;
		targets: readonly number[];
		magnet: boolean;
		fps?: number;
		selected: boolean;
		onselect: () => void;
		onrename?: (value: string) => void;
		/** Override the default double-click rename with an action for each part of the block. */
		ondoubleclick?: (handle: Handle, timing: BlockTiming) => void;
		/** Transient layout only, with null when the gesture ends. */
		onpreview?: (next: BlockTiming | null) => void;
		/** If supplied, owns the drag including its commit or cancellation. */
		oneditgesture?: (
			handle: Handle,
			timing: BlockTiming,
			phase: 'drag' | 'commit' | 'cancel'
		) => void;
		onedit?: (next: BlockTiming) => void;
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
	const gripInset = 2;
	const value = $derived(preview ?? boundBlockTiming(timing, sourceDuration, fps));
	const fadeIn = $derived(
		value.length > 0 ? Math.min((value.fadeIn / value.length) * 100, 100) : 0
	);
	const fadeOut = $derived(
		value.length > 0 ? Math.min((value.fadeOut / value.length) * 100, 100) : 0
	);
	const fadeHandles = $derived.by(() => {
		const clipWidth = Math.max(0, (width * value.length) / (view.end - view.start) - 2);
		const size = Math.min(12, clipWidth / 2);
		const grip = Math.min(10, size);
		// These are the lower tips of the mirrored grip paths in the 10 × 10 viewBox.
		const inTip = (size - grip) / 2 + 0.1 * grip;
		const outTip = (size - grip) / 2 + 0.9 * grip;
		const leftAt = (fraction: number, tip: number) =>
			Math.max(0, Math.min(clipWidth - size, (clipWidth * fraction) / 100 - tip));
		let a = leftAt(fadeIn, inTip);
		let b = leftAt(100 - fadeOut, outTip);
		if (Math.abs(a - b) < size) {
			// Keep both hit areas draggable when the two fades meet.
			const left = Math.max(0, Math.min(clipWidth - size * 2, (a + b - size) / 2));
			[a, b] = fadeIn <= 100 - fadeOut ? [left, left + size] : [left + size, left];
		}
		return {
			fadeIn: a,
			fadeOut: b,
			size,
			grip,
			clipWidth,
			inX: a + inTip,
			outX: b + outTip,
			y: gripInset + 0.9 * grip
		};
	});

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
		const next = dragBlockTiming(
			initial,
			handle,
			delta,
			fps,
			magnet ? targets : [],
			scale * 7,
			sourceDuration,
			timelineDuration
		);
		preview = next;
		onpreview?.(next);
		oneditgesture?.(handle, next, 'drag');
	}
	function finish(event: PointerEvent) {
		if (!gesture || gesture.id !== event.pointerId) return;
		move(event);
		const next = preview;
		const { handle } = gesture;
		clear();
		if (!next) return;
		if (oneditgesture) oneditgesture(handle, next, 'commit');
		else onedit?.(next);
	}
	function clear() {
		gesture = null;
		dragging = null;
		if (preview) onpreview?.(null);
		preview = null;
	}
	function cancel(event?: PointerEvent) {
		if (!gesture || (event && gesture.id !== event.pointerId)) return;
		const { handle, initial, moved } = gesture;
		clear();
		if (moved) oneditgesture?.(handle, initial, 'cancel');
	}
	function doubleClick(event: MouseEvent, handle: Handle) {
		if (!ondoubleclick) return false;
		event.stopPropagation();
		ondoubleclick(handle, value);
		return true;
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
		<div class="fade-areas" aria-hidden="true">
			{#if fadeIn > 0}
				<span
					class="fade-shade"
					style:clip-path={`polygon(0 0, ${fadeHandles.inX}px 0, ${fadeHandles.inX}px ${fadeHandles.y}px, 0 calc(100% - 1px))`}
				></span>
			{/if}
			{#if fadeOut > 0}
				<span
					class="fade-shade"
					style:clip-path={`polygon(100% 0, ${fadeHandles.outX}px 0, ${fadeHandles.outX}px ${fadeHandles.y}px, 100% calc(100% - 1px))`}
				></span>
			{/if}
			<svg class="fade-lines">
				{#if fadeIn > 0}
					<line data-fade="in" x1="0" y1="100%" x2={fadeHandles.inX} y2={fadeHandles.y} />
				{/if}
				{#if fadeOut > 0}
					<line
						data-fade="out"
						x1={fadeHandles.clipWidth}
						y1="100%"
						x2={fadeHandles.outX}
						y2={fadeHandles.y} />
				{/if}
			</svg>
		</div>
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
				if (doubleClick(event, 'move')) return;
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
			}}
			><span class:with-icon={labelIcon} data-block-label>
				{#if labelIcon}<img src={labelIcon} alt="" draggable="false" />{/if}<span>{label}</span>
			</span></button>
	{/if}
	{#each fields as handle}
		<button
			class={'handle ' + handle}
			class:dragging={dragging === handle}
			aria-label={names[handle]}
			title={names[handle]}
			style:left={handle === 'fadeIn' || handle === 'fadeOut'
				? fadeHandles[handle] + 'px'
				: undefined}
			style:width={handle === 'fadeIn' || handle === 'fadeOut'
				? fadeHandles.size + 'px'
				: undefined}
			ondblclick={(event) => doubleClick(event, handle)}
			onpointerdown={(e) => begin(e, handle)}>
			{#if handle === 'fadeIn' || handle === 'fadeOut'}
				<svg
					class="fade-grip"
					aria-hidden="true"
					viewBox="0 0 10 10"
					style:top={gripInset + 'px'}
					width={fadeHandles.grip}
					height={fadeHandles.grip}>
					<path
						d="M1 1H9L1 9Z"
						transform={handle === 'fadeOut' ? 'translate(10 0) scale(-1 1)' : undefined} />
				</svg>
			{/if}
		</button>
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
	.fade-areas,
	.fade-shade,
	.fade-lines {
		position: absolute;
		inset: 0;
		pointer-events: none;
	}
	.fade-shade {
		background: rgb(0 0 0 / 48%);
	}
	.fade-lines {
		width: 100%;
		height: calc(100% - 1px);
	}
	.fade-lines line {
		stroke: rgb(255 255 255 / 62%);
		stroke-linecap: round;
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
	[data-block-label] {
		display: block;
		overflow: hidden;
		text-overflow: ellipsis;
	}
	[data-block-label].with-icon {
		display: inline-flex;
		align-items: center;
		vertical-align: middle;
		gap: 4px;
		max-width: 100%;
		padding: 2px 5px;
		box-sizing: border-box;
		border-radius: 4px;
		background: rgb(16 19 24 / 88%);
		color: #f4f6f7;
	}
	[data-block-label].with-icon > span {
		min-width: 0;
		overflow: hidden;
		text-overflow: ellipsis;
	}
	[data-block-label] img {
		flex: none;
		width: 12px;
		height: 12px;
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
		border-radius: 3px;
	}
	.fade-grip {
		position: absolute;
		left: 50%;
		transform: translateX(-50%);
		pointer-events: none;
		color: #e7eef0;
		fill: currentColor;
		stroke: currentColor;
		stroke-width: 1.25;
		stroke-linejoin: round;
	}
	:is(.fadeIn, .fadeOut):is(:hover, :focus-visible, .dragging) {
		background: rgb(18 21 24 / 80%);
		outline: 1px solid var(--accent-color, #edc680);
		outline-offset: -1px;
	}
	:is(.fadeIn, .fadeOut):is(:hover, :focus-visible, .dragging) .fade-grip {
		color: var(--accent-color, #edc680);
	}
</style>
