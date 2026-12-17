<script lang="ts">
	import { onDestroy, untrack, type Snippet } from 'svelte';
	import { usePanelVisibility } from '../../../dockview/panel-visibility.svelte';
	import { hasNativePresentation } from '../../../host/desktop';
	import type { ExtensionViewContent } from '../../../generated/extension_contracts/ExtensionViewContent';
	import type { ExtensionViewPosition } from '../../../generated/extension_contracts/ExtensionViewPosition';
	import type { ExtensionViewRequest } from '../../../generated/extension_contracts/ExtensionViewRequest';
	import type { ExtensionViewportAction } from '../../../generated/extension_contracts/ExtensionViewportAction';
	import type { ExtensionViewportActionInput } from '../../../generated/extension_contracts/ExtensionViewportActionInput';
	import type { ExtensionViewportFrame } from '../../../generated/extension_contracts/ExtensionViewportFrame';
	import type { ExtensionViewportGestureRequest } from '../../../generated/extension_contracts/ExtensionViewportGestureRequest';
	import type { ExtensionViewportPhase } from '../../../generated/extension_contracts/ExtensionViewportPhase';
	import type { ExtensionViewportTool } from '../../../generated/extension_contracts/ExtensionViewportTool';
	import Viewport2D from '../../viewport/Viewport2D.svelte';
	import type { ViewPoint } from '../../viewport/geometry';
	import { createViewportPointer } from '../../viewport/pointer';
	import ExtensionViewFrame from './ExtensionViewFrame.svelte';
	import { startViewportEdit } from './viewport-edit';
	import { startViewportPointer } from './viewport-pointer';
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
		viewportActions = [],
		background,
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
		viewportActions?: ExtensionViewportAction[];
		background?: Snippet<[(aspect: number) => void]>;
		sendGesture: (request: ExtensionViewportGestureRequest) => Promise<void>;
		onFailure: (position: ExtensionViewPosition | undefined, key: string) => void;
	} = $props();
	const visibility = usePanelVisibility();
	let bridge = $state<ReturnType<typeof ExtensionViewFrame>>();
	let canvas: HTMLDivElement;
	let frame = $state<ExtensionViewportFrame>();
	let aspect = $state(1);
	let outputAspect = $state<number>();
	let selected = $state<string | null>(null);
	let capture = $state<{
		tool: ExtensionViewportTool;
		aspect: number;
		gesture: number;
		last: PointerSample;
		stroke?: { action: string; limit: number; view: ExtensionViewRequest; samples: PointerSample[] };
	}>();
	let nextGesture = 0;
	let failure = $state(false);
	let editFailure = $state<string>();
	let edit = $state.raw<ReturnType<typeof startViewportEdit>>();
	let live = $state.raw<ReturnType<typeof startViewportPointer>>();
	let pendingAction = $state<string>();

	async function commit(view: ExtensionViewRequest, action: string, input: ExtensionViewportActionInput) {
		const key = rendererKey;
		if (!key || pendingAction === key) return;
		pendingAction = key;
		editFailure = undefined;
		try {
			await sendGesture({ phase: 'action', view, action, input });
		} catch (error) {
			if (rendererKey === key) editFailure = error instanceof Error ? error.message : String(error);
		} finally {
			if (pendingAction === key) pendingAction = undefined;
		}
	}

	function remember(stroke: NonNullable<NonNullable<typeof capture>['stroke']>, sample: PointerSample) {
		const previous = stroke.samples.at(-1);
		if (previous?.x === sample.x && previous.y === sample.y && previous.pressure === sample.pressure) return;
		if (stroke.samples.length === stroke.limit) {
			if (stroke.limit === 1) return;
			// Keep the start and latest point while retaining ordered interior samples.
			for (let index = stroke.samples.length - 2; index > 0; index -= 2) stroke.samples.splice(index, 1);
			if (stroke.samples.length === stroke.limit) stroke.samples.pop();
		}
		stroke.samples.push(sample);
	}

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
		if (sent) {
			capture.last = bounded;
			if (capture.stroke && (phase === 'begin' || phase === 'move')) remember(capture.stroke, bounded);
		}
		return sent;
	}
	function finish(phase: 'end' | 'cancel') {
		if (!capture) return;
		const stroke = capture.stroke;
		const sent = send(phase, capture.last);
		edit?.finish(phase === 'cancel');
		live?.finish(phase === 'cancel');
		live = undefined;
		capture = undefined;
		if (phase === 'end' && sent && stroke) {
			void commit(stroke.view, stroke.action, { kind: 'stroke', samples: $state.snapshot(stroke.samples) });
		}
	}
	const pointer = createViewportPointer({
		canvas: () => canvas,
		extent: () => ({ width: 1, height: 1 }),
		ghost: () => {},
		move: (point, event) => {
			if ((capture?.stroke || live) && !event.isTrusted) return;
			if (live && event.type === 'pointerup') return;
			const pressure = event.type === 'pointerup' && capture?.stroke
				? capture.last.pressure
				: viewportPressure(event);
			if (!send('move', { ...point, pressure })) pointer.cancel();
			else if (capture) {
				edit?.update(capture.last);
				live?.update(capture.last);
			}
		},
		finish: () => finish('end'),
		stop: () => finish('cancel')
	});
	function start(event: PointerEvent) {
		const prepared = frame;
		if (
			pointer.active ||
			edit ||
			(pendingAction !== undefined && pendingAction === rendererKey) ||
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
		const action = tool.delivery === 'stroke'
			? viewportActions.find((action) => action.kind === 'stroke' && action.id === tool.id)
			: undefined;
		const attachedRenderer = rendererKey;
		const liveInput = tool.delivery === 'latest' && viewportActions.some(
			(action) => action.kind === 'pointer' && action.id === tool.id
		);
		const gesture = ++nextGesture;
		function showFailure(error: unknown) {
			if (rendererKey !== attachedRenderer || (capture && capture.gesture !== gesture)) return;
			editFailure = error instanceof Error ? error.message : String(error);
			pointer.cancel();
		}
		pointer.start(event, {
			selectable: true,
			editable: true,
			select: () => {},
			begin(point) {
				editFailure = undefined;
				const sample = { ...point, pressure: viewportPressure(event) };
				capture = {
					tool, aspect: outputAspect ?? prepared.aspect, gesture, last: sample,
					stroke: action?.kind === 'stroke' && view
						? { action: action.id, limit: action.maxSamples, view, samples: [] }
						: undefined
				};
				if (!send('begin', sample)) {
					capture = undefined;
					return false;
				}
				if (editable && view) {
					edit = startViewportEdit(
						sendGesture,
						view,
						tool.id,
						showFailure,
						() => { edit = undefined; }
					);
				}
				if (liveInput && view) live = startViewportPointer(sendGesture, view, tool.id, capture.last, showFailure);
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
			outputAspect = undefined;
			failure = false;
			editFailure = undefined;
		});
	});
	$effect(() => {
		const tool = capture?.tool.id;
		const stroke = capture?.stroke;
		if (
			!visibility.visible ||
			(tool && edit && !editableTools?.includes(tool)) ||
			(tool && live && !viewportActions.some((action) => action.kind === 'pointer' && action.id === tool)) ||
			(stroke && !viewportActions.some((action) => action.kind === 'stroke' && action.id === stroke.action))
		) {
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
		aspect={capture?.aspect ?? outputAspect ?? aspect}
		{identity}
		native={!!background && hasNativePresentation()}
		label={`${label} viewport`}
		isEditorCaptureActive={() => pointer.active}
		onfocusout={() => pointer.cancel()}
		onkeydown={(event) => {
			if (event.key !== 'Escape' || !pointer.active) return;
			event.preventDefault();
			event.stopPropagation();
			pointer.cancel();
		}}>
		{#if background}
			{#key rendererKey}
				<div class="background">
					{@render background((ratio) => {
						if (Number.isFinite(ratio) && ratio > 0) outputAspect = ratio;
					})}
				</div>
			{/key}
		{/if}
		<!-- The shared viewport provides keyboard focus and the tool buttons. -->
		<!-- svelte-ignore a11y_no_static_element_interactions -->
		<div
			class="document"
			data-extension-viewport-canvas
			bind:this={canvas}
			onpointerdown={start}
			onpointermove={pointer.move}
			onpointerup={(event) => { if ((!capture?.stroke && !live) || event.isTrusted) pointer.release(event); }}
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
				{#if frame?.tools.length !== 1 || frame.defaultTool !== tool.id}
				<button
					type="button"
					aria-pressed={(selected ?? frame?.defaultTool) === tool.id}
					disabled={!!capture}
					onclick={() => {
						selected = selected === tool.id ? null : tool.id;
					}}>{tool.label}</button>
				{/if}
			{/each}
			{#each viewportActions as action (action.id)}
				{#if action.kind === 'command'}
					<button
						type="button"
						disabled={!view || !!capture || !!edit || pendingAction === rendererKey || failure || !frame}
						onclick={() => {
							if (view) void commit(view, action.id, { kind: 'command' });
						}}>{action.label}</button>
				{/if}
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
	.background,
	.document {
		position: absolute;
		inset: 0;
	}
	.background {
		pointer-events: none;
	}
	.document {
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
