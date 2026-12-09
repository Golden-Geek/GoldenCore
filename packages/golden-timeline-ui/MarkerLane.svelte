<script lang="ts">
	import { timeAt, type TimeView } from './navigation';
	let {
		label,
		markers,
		flags = false,
		selected,
		view,
		position,
		fps,
		oncreate,
		onselect,
		onmove,
		onremove,
		snap = (time) => time
	}: {
		label: string;
		markers: readonly { id: string; time: number; label: string; flagY?: number }[];
		flags?: boolean;
		selected?: string;
		view: TimeView;
		position: number;
		fps: number;
		oncreate?: (time: number, flagY?: number) => void;
		onselect?: (id: string) => void;
		onmove?: (id: string, time: number, flagY?: number) => void;
		onremove?: (id: string) => void;
		snap?: (time: number, id: string) => number;
	} = $props();
	let lane: HTMLDivElement;
	let drag = $state<{
		id: string;
		pointer: number;
		x: number;
		y: number;
		travel: number;
		originalY: number;
		flagY: number;
		original: number;
		time: number;
		moved: boolean;
	} | null>(null);
	const clamp = (time: number) => Math.min(view.end, Math.max(view.start, time));
	const unit = (y: number) => Math.max(0, Math.min(1, y));
	function create(event: MouseEvent) {
		const bounds = lane.getBoundingClientRect();
		if (bounds.width)
			oncreate?.(
				clamp(timeAt(view, (event.clientX - bounds.left) / bounds.width)),
				flags ? unit((event.clientY - bounds.top) / bounds.height) : undefined
			);
	}
	function start(event: PointerEvent, id: string, time: number, flagY = 0) {
		if (event.button !== 0 || drag) return;
		const button = event.currentTarget as HTMLElement;
		button.setPointerCapture(event.pointerId);
		const travel =
			lane.clientHeight - (button.querySelector<HTMLElement>('.flag-label')?.offsetHeight ?? 0);
		drag = {
			id,
			pointer: event.pointerId,
			x: event.clientX,
			y: event.clientY,
			originalY: flagY,
			flagY,
			travel,
			original: time,
			time,
			moved: false
		};
	}
	function move(event: PointerEvent) {
		if (!drag || drag.pointer !== event.pointerId) return;
		const dx = event.clientX - drag.x;
		const dy = flags ? event.clientY - drag.y : 0;
		if (!drag.moved && Math.hypot(dx, dy) < 3) return;
		if (flags && drag.travel > 0) drag.flagY = unit(drag.originalY + dy / drag.travel);
		drag.moved = true;
		drag.time =
			dx === 0
				? drag.original
				: clamp(snap(drag.original + (dx * (view.end - view.start)) / lane.clientWidth, drag.id));
	}
	function finish(event: PointerEvent) {
		if (!drag || drag.pointer !== event.pointerId) return;
		move(event);
		if (drag.moved) onmove?.(drag.id, drag.time, flags ? drag.flagY : undefined);
		else onselect?.(drag.id);
		drag = null;
	}
</script>

<div class="markers" class:flags bind:this={lane} role="group" aria-label={label}>
	<button
		class="surface"
		aria-label={label + ' insertion area'}
		title="Double-click to insert at this time"
		ondblclick={create}
		onclick={(e) => {
			if (e.detail === 0) oncreate?.(clamp(position));
		}}></button>
	{#each markers.filter((m) => m.time >= view.start && m.time <= view.end) as marker (marker.id)}
		{@const time = drag?.id === marker.id ? drag.time : marker.time}
		{@const flagY = drag?.id === marker.id ? drag.flagY : (marker.flagY ?? 0)}
		<button
			class:chosen={selected === marker.id || drag?.id === marker.id}
			style:--flag-y={flagY * 100 + '%'}
			style:--flag-shift={-flagY * 100 + '%'}
			class="marker"
			class:trailing={time > view.start + (view.end - view.start) * 0.92}
			title={marker.label}
			aria-label={marker.label}
			style:left={(100 * (time - view.start)) / (view.end - view.start) + '%'}
			onpointerdown={(e) => start(e, marker.id, marker.time, marker.flagY)}
			onpointermove={move}
			onpointerup={finish}
			onpointercancel={() => (drag = null)}
			onlostpointercapture={() => (drag = null)}
			onclick={(e) => {
				if (e.detail === 0) onselect?.(marker.id);
			}}
			onkeydown={(e) => {
				if (e.key === 'Delete' || e.key === 'Backspace') {
					e.preventDefault();
					e.stopPropagation();
					onremove?.(marker.id);
				}
				if (flags && (e.key === 'ArrowDown' || e.key === 'ArrowUp')) {
					e.preventDefault();
					onmove?.(marker.id, marker.time, unit(flagY + (e.key === 'ArrowDown' ? 0.1 : -0.1)));
				}
				if (e.key === 'ArrowRight' || e.key === 'ArrowLeft') {
					e.preventDefault();
					onmove?.(
						marker.id,
						clamp(marker.time + ((e.key === 'ArrowRight' ? 1 : -1) * 1000) / fps)
					);
				}
			}}>
			{#if flags}<span class="pole" aria-hidden="true"></span><span class="flag-label"
					>{marker.label}</span>
			{:else}{marker.label}{/if}</button>
	{/each}
</div>

<style>
	.markers {
		position: relative;
		height: 100%;
		min-height: 16px;
		overflow: hidden;
	}
	.surface {
		position: absolute;
		inset: 0;
		width: 100%;
		background: transparent;
		border: 0;
		cursor: crosshair;
	}
	.marker {
		position: absolute;
		top: 0;
		max-width: 9rem;
		height: 100%;
		max-height: 2rem;
		min-width: 5px;
		background: #8883;
		color: inherit;
		border: 0;
		border-left: 3px solid var(--accent-color, #e4ab59);
		white-space: nowrap;
		overflow: hidden;
		text-overflow: ellipsis;
		font: inherit;
		cursor: ew-resize;
		touch-action: none;
	}
	.marker.trailing {
		transform: translateX(-100%);
		border-left: 0;
		border-right: 3px solid var(--accent-color, #e4ab59);
	}
	.flags .marker {
		--flag-color: var(--gc-color-timeline-trigger, #edbf76);
		display: flex;
		flex-direction: column;
		align-items: flex-start;
		justify-content: flex-start;
		background: transparent;
		color: inherit;
		border: 0;
		padding: 0;
		border-radius: 0;
		inset-block: 0;
		max-height: none;
		width: max-content;
		max-width: 9rem;
		overflow: visible;
		pointer-events: none;
		text-align: left;
	}
	.pole {
		position: absolute;
		inset-block: 0;
		left: 0;
		width: 6px;
		pointer-events: auto;
		border-left: 2px solid var(--flag-color);
	}
	.flag-label {
		display: block;
		position: relative;
		top: var(--flag-y);
		transform: translateY(var(--flag-shift));
		box-sizing: border-box;
		padding: 2px 9px 3px 8px;
		max-width: 100%;
		white-space: nowrap;
		overflow: hidden;
		text-overflow: ellipsis;
		pointer-events: auto;
		border: 1px solid color-mix(in srgb, var(--flag-color) 45%, transparent);
		border-left: 2px solid var(--flag-color);
		border-radius: 2px 8px 8px 2px;
		font-size: 11px;
		font-weight: 550;
		line-height: 14px;
		background: color-mix(in srgb, var(--flag-color) 20%, var(--gc-color-panel, #292a30));
		box-shadow: 0 1px 3px #0004;
		cursor: move;
	}
	.flags .marker:hover,
	.flags .marker:focus-visible,
	.flags .marker.chosen {
		z-index: 1;
	}
	.flags .marker:hover .flag-label,
	.flags .marker:focus-visible .flag-label,
	.flags .marker.chosen .flag-label {
		background: color-mix(in srgb, var(--flag-color) 38%, var(--gc-color-panel, #292a30));
	}
	.flags .trailing .pole {
		left: auto;
		right: 0;
		border-left: 0;
		border-right: 2px solid var(--flag-color);
	}
	.flags .trailing .flag-label {
		border-radius: 8px 2px 2px 8px;
		border-left-width: 1px;
		border-right: 2px solid var(--flag-color);
	}
</style>
