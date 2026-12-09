<script lang="ts">
	import { timeAt, type TimeView } from './navigation';
	let {
		label,
		markers,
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
		markers: readonly { id: string; time: number; label: string }[];
		view: TimeView;
		position: number;
		fps: number;
		oncreate?: (time: number) => void;
		onselect?: (id: string) => void;
		onmove?: (id: string, time: number) => void;
		onremove?: (id: string) => void;
		snap?: (time: number, id: string) => number;
	} = $props();
	let lane: HTMLDivElement;
	let drag = $state<{
		id: string;
		pointer: number;
		x: number;
		original: number;
		time: number;
		moved: boolean;
	} | null>(null);
	const clamp = (time: number) => Math.min(view.end, Math.max(view.start, time));
	function create(event: MouseEvent) {
		const bounds = lane.getBoundingClientRect();
		if (bounds.width) oncreate?.(clamp(timeAt(view, (event.clientX - bounds.left) / bounds.width)));
	}
	function start(event: PointerEvent, id: string, time: number) {
		if (event.button !== 0 || drag) return;
		(event.currentTarget as HTMLElement).setPointerCapture(event.pointerId);
		drag = { id, pointer: event.pointerId, x: event.clientX, original: time, time, moved: false };
	}
	function move(event: PointerEvent) {
		if (!drag || drag.pointer !== event.pointerId) return;
		const dx = event.clientX - drag.x;
		if (!drag.moved && Math.abs(dx) < 3) return;
		drag.moved = true;
		drag.time = clamp(
			snap(drag.original + (dx * (view.end - view.start)) / lane.clientWidth, drag.id)
		);
	}
	function finish(event: PointerEvent) {
		if (!drag || drag.pointer !== event.pointerId) return;
		move(event);
		if (drag.moved) onmove?.(drag.id, drag.time);
		else onselect?.(drag.id);
		drag = null;
	}
</script>

<div class="markers" bind:this={lane} role="group" aria-label={label}>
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
		<button
			class="marker"
			class:trailing={time > view.start + (view.end - view.start) * 0.92}
			title={marker.label}
			aria-label={marker.label}
			style:left={(100 * (time - view.start)) / (view.end - view.start) + '%'}
			onpointerdown={(e) => start(e, marker.id, marker.time)}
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
				if (e.key === 'ArrowRight' || e.key === 'ArrowLeft') {
					e.preventDefault();
					onmove?.(
						marker.id,
						clamp(marker.time + ((e.key === 'ArrowRight' ? 1 : -1) * 1000) / fps)
					);
				}
			}}>{marker.label}</button>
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
</style>
