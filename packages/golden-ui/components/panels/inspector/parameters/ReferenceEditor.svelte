<script lang="ts">
	import { onDestroy } from 'svelte';
	import { appState, type WorkbenchSession } from '../../../../store/workbench.svelte';
	import type { UiNodeDto } from '../../../../types';
	import { NODE_DRAG_MIME, readNodeDragPayload, resolveDragNode } from '../../../common/node-drag';
	import type { NodePickerModalView } from '../../../../store/node-picker-modal.svelte';
	import { resolveReferenceChoiceProvider } from '../reference-choice-provider';
	import ReferenceChoiceEditor from './ReferenceChoiceEditor.svelte';
	import ReferenceTreeEditor from './ReferenceTreeEditor.svelte';
	let {
		node,
		layoutMode = 'default',
		insideLabel = null,
		referencePickerViews = [],
		readOnly = false
	}: {
		node: UiNodeDto;
		layoutMode?: 'default' | 'widget';
		insideLabel?: string | null;
		referencePickerViews?: NodePickerModalView[];
		readOnly?: boolean;
	} = $props();
	const session = $derived(appState.session);
	const currentNode = $derived(session?.getNodeData(node.node_id));
	const live = $derived(currentNode?.uuid === node.uuid ? currentNode : node);
	const provider = $derived(resolveReferenceChoiceProvider(live, session));

	type Drop = {
		session: WorkbenchSession;
		generation: number;
		history: number;
		parameter: UiNodeDto;
		target: UiNodeDto;
	};
	type Hover = {
		drop: Drop;
		cancel: AbortController;
		result: Promise<string | null>;
	};
	let hover: Hover | null = null;
	let feedback = $state<{ status: 'checking' | 'allowed' | 'refused'; message: string } | null>(
		null
	);

	function unavailable(current: WorkbenchSession | null, parameter: UiNodeDto): string | null {
		if (!current || current.status !== 'connected' || current.loading.visible)
			return 'The project is not ready to edit';
		if (current.hasActiveEditSession) return 'Finish the active edit first';
		const field = current.getNodeData(parameter.node_id);
		if (
			field?.uuid !== parameter.uuid ||
			field.data.kind !== 'parameter' ||
			field.data.param.value.kind !== 'reference'
		)
			return 'The reference field no longer exists';
		if (readOnly || field.data.param.read_only || !field.meta.enabled)
			return 'The reference field is read-only or disabled';
		return null;
	}

	function inspect(event: DragEvent): Drop | string {
		const current = session;
		const reason = unavailable(current, live);
		if (reason || !current) return reason ?? 'The project is not ready to edit';
		const payload = readNodeDragPayload(event);
		const target = resolveDragNode(current.graph.state, payload, current);
		if (!target) return 'The dragged node is unavailable in this project';
		return {
			session: current,
			generation: current.snapshotGeneration,
			history: current.currentHistoryStateId,
			parameter: live,
			target
		};
	}

	function resetHover() {
		hover?.cancel.abort();
		hover = null;
		feedback = null;
	}
	onDestroy(resetHover);

	function check(drop: Drop, signal?: AbortSignal) {
		return drop.session.client
			.checkReferenceDrop({ parameter: drop.parameter.uuid, target: drop.target.uuid }, signal)
			.then((result) => result.refusal)
			.catch((error: unknown) =>
				error instanceof Error ? error.message : 'The reference could not be checked'
			);
	}

	function sameCheck(first: Drop | undefined, second: Drop) {
		return (
			first?.session === second.session &&
			first.generation === second.generation &&
			first.history === second.history &&
			first.parameter.uuid === second.parameter.uuid &&
			first.target.uuid === second.target.uuid
		);
	}

	function dragOver(event: DragEvent) {
		if (!event.dataTransfer?.types.includes(NODE_DRAG_MIME)) return;
		event.preventDefault();
		event.stopPropagation();
		// Native HTML drag-and-drop suppresses drop when the effect is "none". Keep the
		// gesture deliverable so a user who releases over a red field gets a Logger warning.
		event.dataTransfer.dropEffect = 'copy';
		const candidate = inspect(event);
		if (typeof candidate === 'string') {
			resetHover();
			feedback = { status: 'refused', message: candidate };
			return;
		}
		if (sameCheck(hover?.drop, candidate)) return;
		resetHover();
		const cancel = new AbortController();
		const current = { drop: candidate, cancel, result: check(candidate, cancel.signal) };
		hover = current;
		feedback = { status: 'checking', message: 'Checking reference…' };
		void current.result.then((reason) => {
			if (hover !== current) return;
			feedback = reason
				? { status: 'refused', message: reason }
				: { status: 'allowed', message: `Link to ${candidate.target.meta.label}` };
		});
	}

	function dragLeave(event: DragEvent) {
		if (
			event.relatedTarget instanceof Node &&
			event.currentTarget instanceof Element &&
			event.currentTarget.contains(event.relatedTarget)
		)
			return;
		resetHover();
	}

	async function dropReference(event: DragEvent) {
		if (!event.dataTransfer?.types.includes(NODE_DRAG_MIME)) return;
		event.preventDefault();
		event.stopPropagation();
		const candidate = inspect(event);
		const payload = readNodeDragPayload(event);
		const warn = (current: WorkbenchSession | null, parameter: UiNodeDto, reason: string) =>
			current?.appendUiLogRecord(
				'warning',
				'Reference drop',
				`Could not link “${parameter.meta.label}”${payload ? ` to “${payload.label}”` : ''}. ${reason}`
			);
		if (typeof candidate === 'string') {
			resetHover();
			warn(session, live, candidate);
			return;
		}
		const current = candidate.session;
		const inFlight = sameCheck(hover?.drop, candidate) ? hover?.result : undefined;
		if (inFlight) hover = null; // dragend must not cancel an intentional drop
		resetHover();
		const reason = await (inFlight ?? check(candidate));
		if (appState.session !== current || current.snapshotGeneration !== candidate.generation) {
			warn(current, candidate.parameter, 'The project changed during the drop');
			return;
		}
		const failure =
			unavailable(current, candidate.parameter) ??
			(current.getNodeData(candidate.target.node_id)?.uuid === candidate.target.uuid
				? reason
				: 'The dragged node no longer exists');
		if (failure !== null) {
			warn(current, candidate.parameter, failure);
			return;
		}
		const { data } = candidate.parameter;
		if (data.kind !== 'parameter') return;
		try {
			// A choice provider can limit what its menu browses. A direct, explicitly dragged
			// node uses the ordinary parameter intent and its backend authoring constraints.
			await current.sendIntent({
				kind: 'setParam',
				node: candidate.parameter.node_id,
				value: { kind: 'reference', uuid: candidate.target.uuid, relative_path_from_root: [] },
				behaviour: data.param.event_behaviour
			});
		} catch (error) {
			warn(current, candidate.parameter, error instanceof Error ? error.message : String(error));
		}
	}
</script>

<svelte:window ondragend={resetHover} />

<div
	class="reference-drop"
	class:widget-layout={layoutMode === 'widget'}
	data-reference-drop={feedback?.status}
	data-reference-parameter={live.uuid}
	role="group"
	ondragenter={dragOver}
	ondragover={dragOver}
	ondragleave={dragLeave}
	ondrop={dropReference}>
	{#if provider}
		<ReferenceChoiceEditor node={live} {provider} {layoutMode} {insideLabel} {readOnly} />
	{:else}
		<ReferenceTreeEditor node={live} {layoutMode} {insideLabel} {referencePickerViews} {readOnly} />
	{/if}
	{#if feedback}<span class="drop-feedback" role="status">{feedback.message}</span>{/if}
</div>

<style>
	.reference-drop {
		position: relative;
		min-inline-size: 0;
	}
	.widget-layout {
		inline-size: 100%;
		block-size: 100%;
	}
	[data-reference-drop] {
		--reference-drop-color: var(--gc-focus-color, #a3bfff);
		outline: 2px solid var(--reference-drop-color);
		outline-offset: -2px;
		border-radius: 0.25rem;
	}
	[data-reference-drop='allowed'] {
		--reference-drop-color: var(--gc-color-success, #b6ed89);
	}
	[data-reference-drop='refused'] {
		--reference-drop-color: var(--gc-color-error, #ff8585);
	}
	.drop-feedback {
		position: absolute;
		inset: 0;
		z-index: 1;
		display: grid;
		align-items: center;
		padding-inline: 0.45rem;
		overflow: hidden;
		white-space: nowrap;
		pointer-events: none;
		background: var(--gc-color-bg-panel, #24262c);
		color: var(--reference-drop-color);
		box-shadow: inset 0 0 0 2px var(--reference-drop-color);
		border-radius: inherit;
		font-size: 0.75rem;
	}
</style>
