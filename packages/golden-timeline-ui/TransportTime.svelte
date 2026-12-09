<script lang="ts">
	import { tick } from 'svelte';
	import { parseTimeValue } from 'golden_ui/time-value';
	import { displayTime, frameTime } from './navigation';

	let {
		label,
		value,
		fps,
		min = 0,
		max,
		primary = false,
		previewOnPress = false,
		onchange
	}: {
		label: string;
		value: number;
		fps: number;
		min?: number;
		max: number;
		primary?: boolean;
		previewOnPress?: boolean;
		onchange: (value: number, phase: 'drag' | 'commit' | 'cancel') => void;
	} = $props();

	let field = $state<HTMLInputElement>();
	let editing = $state(false);
	let initialText = $state('');
	let preview = $state<number | null>(null);
	let drag: { pointer: number; x: number; start: number } | null = null;
	const normalize = (next: number) => Math.min(max, Math.max(min, frameTime(next, fps)));

	async function edit() {
		initialText = displayTime(value);
		editing = true;
		await tick();
		if (editing && field) {
			field.focus();
			field.select();
		}
	}
	function accept() {
		if (!editing || !field) return;
		const next = parseTimeValue(field.value, 'ms');
		editing = false;
		if (next !== null) onchange(normalize(next), 'commit');
	}
	function start(event: PointerEvent) {
		if (event.button !== 0 || drag) return;
		(event.currentTarget as HTMLButtonElement).setPointerCapture(event.pointerId);
		drag = { pointer: event.pointerId, x: event.clientX, start: value };
		if (previewOnPress) onchange(value, 'drag');
	}
	function move(event: PointerEvent) {
		if (!drag || drag.pointer !== event.pointerId) return;
		const delta = event.clientX - drag.x;
		if (preview === null && Math.abs(delta) < 3) return;
		const next = normalize(
			drag.start + (Math.round(delta / 3) * (event.shiftKey ? 10 : 1) * 1000) / fps
		);
		if (preview !== next) {
			preview = next;
			onchange(next, 'drag');
		}
	}
	function finish(event: PointerEvent) {
		if (!drag || drag.pointer !== event.pointerId) return;
		move(event);
		const next = preview;
		const { start } = drag;
		drag = null;
		preview = null;
		if (next !== null) onchange(next, 'commit');
		else if (previewOnPress) onchange(start, 'cancel');
	}
	function cancel(event: PointerEvent) {
		if (!drag || drag.pointer !== event.pointerId) return;
		const { start } = drag;
		const hadPreview = previewOnPress || preview !== null;
		preview = null;
		drag = null;
		if (hadPreview) onchange(start, 'cancel');
	}
</script>

{#if editing}
	<input
		bind:this={field}
		class:primary
		aria-label={label}
		value={initialText}
		onblur={accept}
		onkeydown={(event) => {
			if (event.key === 'Enter') accept();
			if (event.key === 'Escape') editing = false;
		}} />
{:else}
	<button
		type="button"
		class:primary
		aria-label={label}
		title={label + ' / Drag to adjust or double-click to type'}
		ondblclick={edit}
		onpointerdown={start}
		onpointermove={move}
		onpointerup={finish}
		onpointercancel={cancel}
		onlostpointercapture={cancel}
		onkeydown={(event) => {
			if (['F2', 'Enter', ' '].includes(event.key)) {
				event.preventDefault();
				void edit();
			}
			if (event.key === 'ArrowLeft' || event.key === 'ArrowRight') {
				event.preventDefault();
				onchange(normalize(value + (event.key === 'ArrowLeft' ? -1000 : 1000) / fps), 'commit');
			}
		}}>{displayTime(preview ?? value)}</button>
{/if}

<style>
	button,
	input {
		color: inherit;
		font: inherit;
		font-family: 'Cascadia Mono', 'SF Mono', Consolas, ui-monospace, monospace;
		inline-size: calc(12ch + 12px);
		white-space: nowrap;
		box-sizing: border-box;
		padding: 2px 5px;
		border: 1px solid transparent;
		border-radius: 6px;
		line-height: 1.15;
		min-width: 0;
		text-align: left;
	}
	button {
		background: transparent;
		cursor: ew-resize;
		touch-action: none;
		user-select: none;
	}
	button:hover,
	button:active,
	input {
		background: #8882;
		border-color: #8884;
	}
	.primary {
		font-size: clamp(18px, 9.5cqi, 26px);
		font-weight: 650;
	}
</style>
