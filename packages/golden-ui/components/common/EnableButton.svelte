<script lang="ts">
	import { appState } from '../../store/workbench.svelte';
	import { openNodeContextMenu } from '../../store/node-context-menu.svelte';
	import { observePresetPreview } from '../../store/session/preset-preview.svelte';
	import { sendPatchMetaIntent } from '../../store/ui-intents';
	import type { UiNodeDto } from '../../types';
	import { NODE_ENABLED_ASPECT, presetAncestor, presetManagerNode, PRESET_MANAGER_TYPE } from '../panels/presets/preset-model';
	import { beginEnablementDrag } from './node-drag';

	let { node } = $props<{
		node: UiNodeDto;
	}>();

	let session = $derived(appState.session);
	let liveNode = $derived(session?.graph.state.nodesById.get(node.node_id) ?? node);
	let enabled = $derived(liveNode.meta.enabled);
	let canBeDisabled = $derived(liveNode.meta.can_be_disabled);
	let enabledInHierarchy = $derived(session?.isNodeEnabledInHierarchy(liveNode.node_id) ?? enabled);
	let graph = $derived(session?.graph.state ?? null);
	let supportsPresets = $derived(
		canBeDisabled &&
		(liveNode.data.kind !== 'parameter' || !liveNode.data.param.read_only && liveNode.data.param.value.kind !== 'trigger') &&
		!!presetManagerNode(graph) &&
		!presetAncestor(graph, liveNode, PRESET_MANAGER_TYPE)
	);
	let preview = $derived(supportsPresets ? session?.presetPreview : undefined);
	let previewRow = $derived(preview?.target(liveNode.uuid, NODE_ENABLED_ASPECT));
	let previewEnabled = $derived(previewRow?.value && 'Bool' in previewRow.value ? previewRow.value.Bool : undefined);
	let previewLabel = $derived(previewEnabled ? 'Enabled' : 'Disabled');

	const toggleEnabled = (): void => {
		if (!canBeDisabled) {
			return;
		}
		void sendPatchMetaIntent(liveNode.node_id, { enabled: !enabled });
	};
</script>

<button
	type="button"
	class="enable-button"
	role="switch"
	aria-label="Toggle node enabled"
	aria-checked={enabledInHierarchy}
	class:enabled={previewEnabled ?? enabledInHierarchy}
	class:parent-disabled={previewEnabled === undefined && enabled && !enabledInHierarchy}
	class:preset-preview={previewEnabled !== undefined}
	class:preset-inherited={previewEnabled !== undefined && previewRow?.origin.preset !== previewRow?.preset}
	data-preset-preview={previewEnabled === undefined ? undefined : previewLabel.toLowerCase()}
	title={previewEnabled === undefined
		? enabledInHierarchy ? 'Node enabled' : enabled ? 'Disabled by parent' : 'Node disabled'
		: `Preset preview · ${previewLabel} · ${previewRow?.originLabel}`}
	draggable={supportsPresets}
	data-local-context-menu={supportsPresets ? '' : undefined}
	use:observePresetPreview={{ preview, kind: 'target', uuid: liveNode.uuid, aspect: NODE_ENABLED_ASPECT, hover: true }}
	tabindex="0"
	onclick={(event) => {
		event.stopPropagation();
		toggleEnabled();
	}}
	ondragstart={(event) => {
		if (!supportsPresets || !session) return;
		event.stopPropagation();
		beginEnablementDrag(event, liveNode, session);
	}}
	oncontextmenu={(event) => {
		if (!supportsPresets) return;
		event.preventDefault();
		event.stopPropagation();
		openNodeContextMenu(liveNode.node_id, event.clientX, event.clientY, { presetAspect: NODE_ENABLED_ASPECT });
	}}></button>

<style>
	.enable-button {
		width: 0.5rem;
		height: 0.5rem;
		border-radius: 2rem;
		display: inline-block;
		background-color: rgba(50, 50, 50, 0.5);
		cursor: pointer;
		vertical-align: middle;
		transition:
			background-color 0.2s ease,
			box-shadow 0.2s ease,
			border 0.2s ease;
		border: solid 1px rgba(200, 200, 200, 0.5);
		padding: 0;
	}

	.enable-button.enabled {
		background-color: var(--gc-color-node-enabled);
		box-shadow: 0 0 0.3rem var(--gc-color-node-enabled);
	}

	.enable-button.parent-disabled {
		background-color: var(--gc-color-node-inactive);
		box-shadow: 0 0 0.3rem var(--gc-color-node-inactive);
	}

	.enable-button.preset-preview {
		outline: 1px solid var(--gc-preset-preview-local, #65d6e1);
		outline-offset: 2px;
	}

	.enable-button.preset-inherited {
		outline: 1px dashed var(--gc-preset-preview-inherited, #bd9cf2);
	}
</style>
