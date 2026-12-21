<script lang="ts">
	import { onDestroy } from 'svelte';
	import RenameField from './RenameField.svelte';
	import { frameTime, markerMotion, timeAt, type TimeView } from './navigation';
	type Marker = {
		id: string;
		time: number;
		label: string;
		flagY?: number;
		renameable?: boolean;
		action?: 'Pause' | 'Jump';
		target?: string;
	};
	let {
		label,
		markers,
		flags = false,
		ripple,
		selected,
		view,
		position,
		fps,
		oncreate,
		onselect,
		onmove,
		onmovegesture,
		onrename,
		onremove,
		snap = (time) => time
	}: {
		label: string;
		markers: readonly Marker[];
		flags?: boolean;
		ripple?: boolean;
		selected?: string;
		view: TimeView;
		position: number;
		fps: number;
		oncreate?: (time: number, flagY?: number) => void;
		onselect?: (id: string) => void;
		onmove?: (id: string, time: number, flagY?: number, ripple?: boolean) => void;
		onmovegesture?: (
			id: string,
			phase: 'drag' | 'commit' | 'cancel',
			time: number,
			flagY?: number,
			ripple?: boolean
		) => void;
		onrename?: (id: string, value: string) => void;
		onremove?: (id: string) => void;
		snap?: (time: number, id: string) => number;
	} = $props();
	let renaming = $state<string | null>(null);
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
		motion: ReturnType<typeof markerMotion>;
		time: number;
		moved: boolean;
	} | null>(null);
	const clamp = (time: number) => frameTime(Math.min(view.end, Math.max(view.start, time)), fps);
	const unit = (y: number) => Math.max(0, Math.min(1, y));
	const markerById = $derived(new Map(markers.map((marker) => [marker.id, marker])));
	const timeOf = (marker: Marker) => (drag?.id === marker.id ? drag.time : marker.time);
	const links = $derived.by(() => {
		const links = [];
		const span = view.end - view.start;
		for (const source of markers) {
			if (source.action !== 'Jump' || !source.target) continue;
			const target = markerById.get(source.target);
			if (!target) continue;
			const from = timeOf(source),
				to = timeOf(target);
			const left = Math.max(view.start, Math.min(from, to));
			const right = Math.min(view.end, Math.max(from, to));
			if (right < left) continue;
			links.push({
				source,
				target,
				left: (100 * (left - view.start)) / span,
				width: (100 * (right - left)) / span,
				backward: to < from
			});
		}
		return links;
	});
	function actionLabel(marker: Marker) {
		if (marker.action === 'Pause') return 'Pause playback';
		if (marker.action === 'Jump') {
			const target = marker.target && markerById.get(marker.target);
			return target ? 'Jump to ' + target.label : 'Jump (no destination)';
		}
		return undefined;
	}
	function create(event: MouseEvent) {
		const bounds = lane.getBoundingClientRect();
		if (bounds.width)
			oncreate?.(
				clamp(timeAt(view, (event.clientX - bounds.left) / bounds.width)),
				flags ? unit((event.clientY - bounds.top) / bounds.height) : undefined
			);
	}
	function motion(time: number, alt: boolean) {
		return markerMotion(
			view,
			fps,
			ripple === undefined ? [] : markers.map((m) => m.time),
			time,
			ripple,
			alt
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
			motion: motion(time, event.altKey),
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
				: drag.motion.clamp(
						snap(drag.original + (dx * drag.motion.span) / lane.clientWidth, drag.id)
					);
		onmovegesture?.(drag.id, 'drag', drag.time, flags ? drag.flagY : undefined, drag.motion.ripple);
	}
	function finish(event: PointerEvent) {
		if (!drag || drag.pointer !== event.pointerId) return;
		move(event);
		if (drag.moved) {
			const flagY = flags ? drag.flagY : undefined;
			if (onmovegesture) onmovegesture(drag.id, 'commit', drag.time, flagY, drag.motion.ripple);
			else onmove?.(drag.id, drag.time, flagY, drag.motion.ripple);
		} else onselect?.(drag.id);
		drag = null;
	}
	function cancel(event?: PointerEvent) {
		if (!drag || (event && drag.pointer !== event.pointerId)) return;
		if (drag.moved)
			onmovegesture?.(
				drag.id,
				'cancel',
				drag.original,
				flags ? drag.originalY : undefined,
				drag.motion.ripple
			);
		drag = null;
	}
	onDestroy(cancel);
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
	{#each links as link (link.source.id)}
		<span
			class="jump-link"
			class:backward={link.backward}
			style:left={link.left + '%'}
			style:width={link.width + '%'}
			data-source={link.source.id}
			data-target={link.target.id}
			aria-hidden="true"></span>
	{/each}
	{#each markers.filter((m) => drag?.id === m.id || (m.time >= view.start && m.time <= view.end)) as marker (marker.id)}
		{@const time = timeOf(marker)}
		{@const trailing = time > view.start + (view.end - view.start) * 0.92}
		{@const left = (100 * (time - view.start)) / (view.end - view.start) + '%'}
		{@const action = actionLabel(marker)}
		{@const description = action ? marker.label + ' - ' + action : marker.label}
		{@const flagY = drag?.id === marker.id ? drag.flagY : (marker.flagY ?? 0)}
		<button
			class:chosen={selected === marker.id || drag?.id === marker.id}
			style:--flag-y={flagY * 100 + '%'}
			style:--flag-shift={-flagY * 100 + '%'}
			class="marker"
			class:pause={marker.action === 'Pause'}
			class:jump={marker.action === 'Jump'}
			class:trailing
			title={description}
			aria-label={description}
			style:left
			onpointerdown={(e) => start(e, marker.id, marker.time, marker.flagY)}
			ondblclick={() => {
				if (onrename && marker.renameable) renaming = marker.id;
			}}
			onpointermove={move}
			onpointerup={finish}
			onpointercancel={cancel}
			onlostpointercapture={cancel}
			onclick={(e) => {
				if (e.detail === 0) onselect?.(marker.id);
			}}
			onkeydown={(e) => {
				if (e.key === 'F2' && onrename && marker.renameable) {
					e.preventDefault();
					renaming = marker.id;
					return;
				}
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
					const step = motion(marker.time, e.altKey);
					onmove?.(
						marker.id,
						step.clamp(marker.time + ((e.key === 'ArrowRight' ? 1 : -1) * 1000) / fps),
						undefined,
						step.ripple
					);
				}
			}}>
			{#if flags}<span class="pole" aria-hidden="true"></span><span class="flag-label"
					>{marker.label}</span>
			{:else}
				{#if marker.action}
					<svg class="cue-icon" viewBox="0 0 16 16" aria-hidden="true">
						{#if marker.action === 'Pause'}<path d="M4 3h3v10H4zm5 0h3v10H9z" fill="currentColor" />
						{:else}<path
								d="M2.5 12V8a3 3 0 0 1 3-3H13m-4-3 4 3-4 3"
								fill="none"
								stroke="currentColor"
								stroke-width="1.7"
								stroke-linecap="round"
								stroke-linejoin="round" />{/if}
					</svg>
				{/if}
				{marker.label}
			{/if}</button>
		{#if renaming === marker.id && onrename}
			<div
				class="rename-marker"
				style:--rename-x={left}
				style:--rename-y={(flags ? flagY * 100 : 0) + '%'}>
				<RenameField
					label={flags ? 'Trigger name' : 'Cue name'}
					value={marker.label}
					onclose={() => (renaming = null)}
					onrename={(value) => onrename?.(marker.id, value)} />
			</div>
		{/if}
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
	.rename-marker {
		position: absolute;
		z-index: 3;
		top: var(--rename-y);
		transform: translateY(calc(-1 * var(--rename-y)));
		width: min(120px, 100%);
		left: clamp(0px, var(--rename-x), calc(100% - min(120px, 100%)));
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
		border-left: 3px solid var(--cue-color, var(--accent-color, #e4ab59));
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
		border-right: 3px solid var(--cue-color, var(--accent-color, #e4ab59));
	}
	.marker.pause {
		--cue-color: #ef9984;
	}
	.marker.jump {
		--cue-color: #83cbbf;
	}
	.marker.pause,
	.marker.jump {
		background: color-mix(in srgb, var(--cue-color) 20%, var(--panel-bg, #292a30));
		border-radius: 0 3px 3px 0;
	}
	.markers:has(.jump-link):not(.flags) .marker {
		height: calc(100% - 6px);
	}
	.cue-icon {
		width: 12px;
		height: 12px;
		vertical-align: -2px;
		margin-right: 2px;
		color: var(--cue-color);
	}
	.jump-link {
		position: absolute;
		bottom: 3px;
		height: 1px;
		min-width: 2px;
		background: #83cbbf9c;
		pointer-events: none;
	}
	.jump-link::before {
		content: '';
		position: absolute;
		left: 0;
		bottom: 0;
		width: 1px;
		height: 4px;
		background: inherit;
	}
	.jump-link::after {
		content: '';
		position: absolute;
		right: 0;
		top: -2px;
		width: 4px;
		height: 4px;
		border-top: 1px solid #83cbbf;
		border-right: 1px solid #83cbbf;
		transform: rotate(45deg);
	}
	.jump-link.backward::before {
		left: auto;
		right: 0;
	}
	.jump-link.backward::after {
		right: auto;
		left: 0;
		transform: rotate(-135deg);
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
