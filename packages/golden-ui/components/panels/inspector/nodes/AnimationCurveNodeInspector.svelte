<script lang="ts">
	import { appState } from '../../../../store/workbench.svelte';
	import type { NodeId, UiNodeDto } from '../../../../types';
	import type { NodeInspectorComponentProps } from '../node-inspector-registry';
	import NodeInspector from '../NodeInspector.svelte';
	import AnimationCurveNodeEditor from '../../../common/AnimationCurveNodeEditor.svelte';
	import { createCurveInspectorSelection } from './curve-selection.svelte';

	let { node, level, defaultHeader, defaultContent }: NodeInspectorComponentProps = $props();

	const CURVE_NODE_TYPE = 'animation_curve';
	const KEY_NODE_TYPE = 'animation_curve_key';
	const EASING_NODE_TYPE = 'animation_curve_easing';
	const RANGE_NODE_TYPE = 'animation_curve_range';
	const DECL_EASING = 'easing';
	const DECL_RANGE = 'range';

	const canvasId = $props.id();
	const minCanvasHeight = 96;
	let viewportHeight = $state(0);
	let canvasHost = $state<HTMLDivElement>();
	let canvasHeight = $state(0);
	let resizedHeight = $state<number | null>(null);
	let resizeDrag = $state<{ pointerId: number; y: number; height: number } | null>(null);
	let maxCanvasHeight = $derived(Math.max(minCanvasHeight, Math.floor(viewportHeight * 0.75)));
	let displayedHeight = $derived(
		Math.max(minCanvasHeight, Math.min(canvasHeight, maxCanvasHeight))
	);
	let defaultCanvasHeight = $derived(level === 0 ? 'min(32rem, 50vh)' : 'min(11rem, 24vh)');
	let canvasSize = $derived(
		`clamp(${minCanvasHeight}px, ${resizedHeight === null ? defaultCanvasHeight : `${resizedHeight}px`}, max(${minCanvasHeight}px, 75vh))`
	);

	function resizeTo(height: number) {
		resizedHeight = Math.min(maxCanvasHeight, Math.max(minCanvasHeight, Math.round(height)));
	}

	function startResize(event: PointerEvent & { currentTarget: HTMLDivElement }) {
		if (!event.isPrimary || event.button !== 0) return;
		event.preventDefault();
		event.currentTarget.focus({ preventScroll: true });
		event.currentTarget.setPointerCapture(event.pointerId);
		resizeDrag = {
			pointerId: event.pointerId,
			y: event.clientY,
			height: canvasHost?.clientHeight ?? canvasHeight
		};
	}

	function moveResize(event: PointerEvent) {
		if (resizeDrag?.pointerId === event.pointerId)
			resizeTo(resizeDrag.height + event.clientY - resizeDrag.y);
	}

	function endResize(event: PointerEvent) {
		if (resizeDrag?.pointerId === event.pointerId) resizeDrag = null;
	}

	function resizeWithKeys(event: KeyboardEvent) {
		const step = event.shiftKey ? 48 : 16;
		const height = Math.min(
			maxCanvasHeight,
			resizedHeight ?? canvasHost?.clientHeight ?? canvasHeight
		);
		switch (event.key) {
			case 'ArrowUp':
				resizeTo(height + step);
				break;
			case 'ArrowDown':
				resizeTo(height - step);
				break;
			case 'Home':
				resizeTo(minCanvasHeight);
				break;
			case 'End':
				resizeTo(maxCanvasHeight);
				break;
			default:
				return;
		}
		event.preventDefault();
		event.stopPropagation();
	}

	let session = $derived(appState.session);
	let graphNodesById = $derived(session?.graph.state.nodesById ?? null);
	let liveNode: UiNodeDto = $derived(session?.graph.state.nodesById.get(node.node_id) ?? node);

	let selected_key_id = $state<NodeId | null>(null);
	let selected_key_ids = $state<NodeId[]>([]);
	let selected_curve_owner_key_ids = $state<NodeId[]>([]);
	const selection = createCurveInspectorSelection({
		get session() {
			return session;
		},
		get owner() {
			return liveNode;
		},
		get publishToWorkbench() {
			return level === 0;
		},
		read: () => ({
			key: selected_key_id,
			keys: selected_key_ids,
			segments: selected_curve_owner_key_ids
		}),
		write: (value) => {
			selected_key_id = value.key;
			selected_key_ids = value.keys;
			selected_curve_owner_key_ids = value.segments;
		}
	});

	const same_node_id_array = (left: NodeId[], right: NodeId[]): boolean => {
		if (left.length !== right.length) {
			return false;
		}
		for (let index = 0; index < left.length; index += 1) {
			if (left[index] !== right[index]) {
				return false;
			}
		}
		return true;
	};

	let editable_curve_range_node = $derived.by((): UiNodeDto | null => {
		if (!graphNodesById || liveNode.node_type !== CURVE_NODE_TYPE) {
			return null;
		}
		for (const child_id of liveNode.children) {
			const child = graphNodesById.get(child_id);
			if (!child || child.decl_id !== DECL_RANGE || child.node_type !== RANGE_NODE_TYPE) {
				continue;
			}
			return child;
		}
		return null;
	});

	let selected_key_node = $derived.by((): UiNodeDto | null => {
		if (selected_key_id === null) {
			return null;
		}
		return graphNodesById?.get(selected_key_id) ?? null;
	});

	let selected_curve_easing_node = $derived.by((): UiNodeDto | null => {
		if (!graphNodesById) {
			return null;
		}
		for (const owner_key_id of selected_curve_owner_key_ids) {
			const key_node = graphNodesById.get(owner_key_id);
			if (!key_node || key_node.node_type !== KEY_NODE_TYPE) {
				continue;
			}
			for (const child_id of key_node.children) {
				const child = graphNodesById.get(child_id);
				if (!child || child.decl_id !== DECL_EASING || child.node_type !== EASING_NODE_TYPE) {
					continue;
				}
				return child;
			}
		}
		return null;
	});

	$effect(() => {
		if (!graphNodesById || liveNode.node_type !== CURVE_NODE_TYPE) {
			selected_key_id = null;
			selected_key_ids = [];
			return;
		}

		const available_key_ids = new Set<NodeId>();
		for (const child_id of liveNode.children) {
			const child = graphNodesById.get(child_id);
			if (child?.node_type === KEY_NODE_TYPE) {
				available_key_ids.add(child.node_id);
			}
		}

		const filtered_selection = selected_key_ids.filter((key_id) => available_key_ids.has(key_id));
		if (!same_node_id_array(filtered_selection, selected_key_ids)) {
			selected_key_ids = filtered_selection;
		}
		if (selected_key_id !== null && !available_key_ids.has(selected_key_id)) {
			selected_key_id = filtered_selection[0] ?? null;
		}
		if (selected_key_id === null && filtered_selection.length > 0) {
			selected_key_id = filtered_selection[0];
		}
	});
</script>

<svelte:window bind:innerHeight={viewportHeight} />

{#snippet curveContent()}
	<div class="animation-curve-node-inspector">
		<div class="curve-editor">
			<div
				id={canvasId}
				bind:this={canvasHost}
				bind:clientHeight={canvasHeight}
				onpointerdowncapture={selection.arm}
				onkeydowncapture={selection.arm}
				oncontextmenucapture={selection.arm}>
				<AnimationCurveNodeEditor
					curveNode={liveNode}
					selectCreatedInWorkbench={level === 0}
					onselectionclear={selection.clear}
					onselectioninput={selection.select}
					bind:selected_key_id
					bind:selected_key_ids
					bind:selected_curve_owner_key_ids
					showGrid={true}
					showNumbers={true}
					showBounds={true}
					canvasHeight={canvasSize} />
			</div>
			<div
				class="curve-resize-grip"
				class:resizing={resizeDrag !== null}
				role="slider"
				tabindex="0"
				aria-label="Resize curve editor"
				aria-orientation="vertical"
				aria-controls={canvasId}
				aria-valuemin={minCanvasHeight}
				aria-valuemax={maxCanvasHeight}
				aria-valuenow={displayedHeight}
				aria-valuetext={`${displayedHeight} pixels`}
				onpointerdown={startResize}
				onpointermove={moveResize}
				onpointerup={endResize}
				onpointercancel={endResize}
				onlostpointercapture={endResize}
				onkeydown={resizeWithKeys}>
			</div>
		</div>
		<div class="curve-params-editor">
			{#if selected_key_node}
				<div class="selected-key-node-inspector">
					<NodeInspector nodes={[selected_key_node]} level={level + 1} order="solo" />
				</div>
			{:else if selected_curve_easing_node}
				<div class="selected-curve-node-inspector">
					<NodeInspector nodes={[selected_curve_easing_node]} level={level + 1} order="solo" />
				</div>
			{:else if editable_curve_range_node}
				<div class="range-node-inspector">
					<NodeInspector nodes={[editable_curve_range_node]} level={level + 1} order="solo" />
				</div>
			{:else}
				<div class="empty-state">Select a key or a curve segment to edit it.</div>
			{/if}
		</div>
	</div>
{/snippet}

{#if liveNode.node_type === CURVE_NODE_TYPE}
	{@render defaultHeader?.()}
	{@render defaultContent?.(curveContent)}
{/if}

<style>
	.animation-curve-node-inspector {
		display: flex;
		flex-direction: column;
		gap: 0.6rem;
		height: 100%;
		width: 100%;
		max-width: 100%;
		min-inline-size: 0;
		min-block-size: 0;
		box-sizing: border-box;
		overflow: hidden;
	}

	.curve-editor {
		flex: 0 0 auto;
		inline-size: 100%;
		max-inline-size: 100%;
		min-inline-size: 0;
		box-sizing: border-box;
		overflow: hidden;
	}

	.curve-editor :global(.curve-canvas-container),
	.curve-editor :global(.curve-canvas-wrap) {
		inline-size: 100%;
		max-inline-size: 100%;
		min-inline-size: 0;
		overflow: hidden;
	}

	.curve-resize-grip {
		display: grid;
		place-items: center;
		block-size: 0.875rem;
		cursor: ns-resize;
		touch-action: none;
		user-select: none;
	}

	.curve-resize-grip::after {
		content: '';
		inline-size: 2rem;
		block-size: 0.1875rem;
		border-radius: 1rem;
		background: var(--gc-color-text, currentColor);
		opacity: 0.4;
	}

	.curve-resize-grip:hover::after,
	.curve-resize-grip:focus-visible::after,
	.curve-resize-grip.resizing::after {
		opacity: 0.9;
	}

	.curve-resize-grip:focus-visible {
		outline-offset: -2px;
	}

	.curve-params-editor {
		display: flex;
		flex-direction: column;
		flex: 1 1 auto;
		min-inline-size: 0;
		min-block-size: 0;
		overflow: auto;
	}

	.range-node-inspector {
		overflow: auto;
		min-inline-size: 0;
	}

	.selected-key-node-inspector {
		overflow: auto;
		height: 100%;
		min-inline-size: 0;
	}

	.selected-curve-node-inspector {
		overflow: auto;
		height: 100%;
		min-inline-size: 0;
	}

	.empty-state {
		font-size: 0.67rem;
		opacity: 0.68;
		padding: 0.45rem;
		border-radius: 0.28rem;
		background: rgba(255, 255, 255, 0.03);
	}
</style>
