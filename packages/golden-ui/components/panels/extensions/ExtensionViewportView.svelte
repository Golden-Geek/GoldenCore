<script lang="ts">
	import { onDestroy, untrack } from 'svelte';
	import { usePanelVisibility } from '../../../dockview/panel-visibility.svelte';
	import type { ExtensionViewContent } from '../../../generated/extension_contracts/ExtensionViewContent';
	import type { ExtensionViewPosition } from '../../../generated/extension_contracts/ExtensionViewPosition';
	import type { ExtensionViewRequest } from '../../../generated/extension_contracts/ExtensionViewRequest';
	import type { ExtensionViewportFrame } from '../../../generated/extension_contracts/ExtensionViewportFrame';
	import type { ExtensionViewportGestureRequest } from '../../../generated/extension_contracts/ExtensionViewportGestureRequest';
	import type { ExtensionViewportPhase } from '../../../generated/extension_contracts/ExtensionViewportPhase';
	import type { ExtensionViewportTool } from '../../../generated/extension_contracts/ExtensionViewportTool';
	import Viewport2D from '../../viewport/Viewport2D.svelte';
	import type { ViewPoint } from '../../viewport/geometry';
	import { createViewportPointer } from '../../viewport/pointer';
	import ExtensionViewFrame from './ExtensionViewFrame.svelte';
	import { startViewportEdit } from './viewport-edit';
	import { hitViewportTool, viewportPressure } from './viewport-presentation';

	type PointerSample = ViewPoint & { pressure: number };

	const {
		identity,
		rendererKey,
		shellUrl,
		label,
		content,
		view,
		editableTools,
		sendGesture,
		onFailure
	}: {
		identity: string;
		rendererKey: string | null;
		shellUrl: string;
		label: string;
		content?: ExtensionViewContent;
		view?: ExtensionViewRequest;
		editableTools?: string[];
		sendGesture: (request: ExtensionViewportGestureRequest) => Promise<void>;
		onFailure: (position: ExtensionViewPosition | undefined, key: string) => void;
	} = $props();
	const visibility = usePanelVisibility();
	let bridge = $state<ReturnType<typeof ExtensionViewFrame>>();
	let canvas: HTMLDivElement;
	let frame = $state<ExtensionViewportFrame>();
	let aspect = $state(1);
	let selected = $state<string | null>(null);
	let capture = $state<{
		tool: ExtensionViewportTool;
		aspect: number;
		gesture: number;
		last: PointerSample;
	}>();
	let nextGesture = 0;
	let failure = $state(false);
	let editFailure = $state<string>();
	let edit: ReturnType<typeof startViewportEdit> | undefined;

	function send(phase: ExtensionViewportPhase, point: PointerSample): boolean {
		if (!capture || !bridge) return false;
		const bounded = {
			x: Math.max(0, Math.min(1, point.x)),
			y: Math.max(0, Math.min(1, point.y)),
			pressure: point.pressure
		};
		const sent = bridge.sendInput(
			{ ...bounded, gesture: capture.gesture, tool: capture.tool.id, phase },
			capture.tool.delivery
		);
		if (sent) capture.last = bounded;
		return sent;
	}
	function finish(phase: 'end' | 'cancel') {
		if (!capture) return;
		send(phase, capture.last);
		edit?.finish(phase === 'cancel');
		capture = undefined;
	}
	const pointer = createViewportPointer({
		canvas: () => canvas,
		extent: () => ({ width: 1, height: 1 }),
		ghost: () => {},
		move: (point, event) => {
			if (!send('move', { ...point, pressure: viewportPressure(event) })) pointer.cancel();
			else if (capture) edit?.update(capture.last);
		},
		finish: () => finish('end'),
		stop: () => finish('cancel')
	});
	function start(event: PointerEvent) {
		const prepared = frame;
		if (
			pointer.active ||
			edit ||
			!prepared ||
			!visibility.visible ||
			!event.isTrusted ||
			event.button !== 0 ||
			event.defaultPrevented
		)
			return;
		const at = pointer.point(event);
		const tool = at ? hitViewportTool(prepared, selected, at) : undefined;
		if (!tool) return;
		const editable = editableTools?.includes(tool.id) ?? false;
		const attachedRenderer = rendererKey;
		pointer.start(event, {
			selectable: true,
			editable: true,
			select: () => {},
			begin(point) {
				editFailure = undefined;
				const sample = { ...point, pressure: viewportPressure(event) };
				capture = { tool, aspect: prepared.aspect, gesture: ++nextGesture, last: sample };
				if (!send('begin', sample)) {
					capture = undefined;
					return false;
				}
				if (editable && view) {
					edit = startViewportEdit(
						sendGesture,
						view,
						tool.id,
						(error) => {
							if (rendererKey !== attachedRenderer) return;
							editFailure = error instanceof Error ? error.message : String(error);
							pointer.cancel();
						},
						() => { edit = undefined; }
					);
				}
				return true;
			}
		});
	}
	function accept(next: ExtensionViewportFrame) {
		frame = next;
		aspect = next.aspect;
		if (!next.tools.some((tool) => tool.id === selected)) selected = null;
	}
	function stop(position: ExtensionViewPosition | undefined, key: string) {
		if (key !== rendererKey) return;
		pointer.cancel();
		frame = undefined;
		failure = true;
		onFailure(position, key);
	}
	$effect.pre(() => {
		void rendererKey;
		untrack(() => {
			pointer.cancel();
			frame = undefined;
			failure = false;
			editFailure = undefined;
		});
	});
	$effect(() => {
		const tool = capture?.tool.id;
		if (!visibility.visible || (tool && edit && !editableTools?.includes(tool))) {
			untrack(pointer.cancel);
		}
	});
	onDestroy(pointer.cancel);
</script>

<svelte:window onblur={pointer.cancel} />
{#if rendererKey && content}
	{#key rendererKey}
		<ExtensionViewFrame
			bind:this={bridge}
			{shellUrl}
			{label}
			{content}
			{rendererKey}
			surface="viewport"
			onFrame={accept}
			onFailure={stop} />
	{/key}
{/if}

<div class="extension-viewport">
	<Viewport2D
		aspect={capture?.aspect ?? aspect}
		{identity}
		label={`${label} viewport`}
		isEditorCaptureActive={() => pointer.active}
		onfocusout={() => pointer.cancel()}
		onkeydown={(event) => {
			if (event.key !== 'Escape' || !pointer.active) return;
			event.preventDefault();
			event.stopPropagation();
			pointer.cancel();
		}}>
		<!-- The shared viewport provides keyboard focus and the tool buttons. -->
		<!-- svelte-ignore a11y_no_static_element_interactions -->
		<div
			class="document"
			data-extension-viewport-canvas
			bind:this={canvas}
			onpointerdown={start}
			onpointermove={pointer.move}
			onpointerup={(event) => pointer.release(event)}
			onpointercancel={(event) => pointer.release(event, true)}
			onlostpointercapture={(event) => pointer.release(event, true)}>
			{#each frame?.overlays ?? [] as overlay}
				<div
					class={`overlay ${overlay.tone}`}
					aria-hidden="true"
					style:left={`${overlay.bounds.x * 100}%`}
					style:top={`${overlay.bounds.y * 100}%`}
					style:width={`${overlay.bounds.width * 100}%`}
					style:height={`${overlay.bounds.height * 100}%`}>
				</div>
			{/each}
		</div>
		{#snippet actions()}
			{#each frame?.tools ?? [] as tool (tool.id)}
				<button
					type="button"
					aria-pressed={selected === tool.id}
					disabled={!!capture}
					onclick={() => {
						selected = selected === tool.id ? null : tool.id;
					}}>{tool.label}</button>
			{/each}
		{/snippet}
	</Viewport2D>
	<p role="status" aria-label="Extension viewport status">
		{failure ? 'The isolated viewport stopped responding.' : (editFailure ?? frame?.text ?? 'Preparing viewport…')}
	</p>
</div>

<style>
	.extension-viewport {
		display: grid;
		grid-template-rows: minmax(0, 1fr) auto;
		min-block-size: 0;
	}
	.document {
		position: absolute;
		inset: 0;
		touch-action: none;
	}
	.overlay {
		position: absolute;
		box-sizing: border-box;
		pointer-events: none;
		border: 1px solid currentColor;
		background: color-mix(in srgb, currentColor 18%, transparent);
	}
	.accent {
		color: var(--gc-color-accent, #64b4ff);
	}
	.muted {
		color: #a4afbd;
	}
	.warning {
		color: #efb160;
	}
	button[aria-pressed='true'] {
		color: var(--gc-color-accent, #64b4ff);
	}
	p {
		margin: 0;
		padding: 0.35rem 0.6rem;
		white-space: pre-wrap;
		overflow-wrap: anywhere;
	}
</style>
