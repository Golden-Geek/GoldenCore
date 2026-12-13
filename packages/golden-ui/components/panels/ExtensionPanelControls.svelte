<script lang="ts">
	import type { ExtensionPanelControls } from '../../extensions/panel';
	import { panelNodes } from '../../extensions/panel-host';
	import type { WorkbenchSession } from '../../store/workbench/session-types';
	import type { UiNodeDto } from '../../types';
	import NodeInspector from './inspector/NodeInspector.svelte';
	import OutlinerItem from './outliner/OutlinerItem.svelte';

	let {
		session,
		target,
		controls
	}: {
		session: WorkbenchSession;
		target: UiNodeDto;
		controls: ExtensionPanelControls;
	} = $props();
	const nodes = $derived(panelNodes(session, target));
	const inspector = $derived(
		(controls.inspector ?? []).map((path) => nodes.get(path)).filter((node) => node != null)
	);
	const outliner = $derived(
		(controls.outliner ?? [])
			.map((path) => nodes.get(path))
			.filter((node): node is UiNodeDto => node?.node_type === 'folder')
			.map((collection) => ({
				label: collection.meta.label,
				id: collection.node_id,
				rows: collection.children
					.map((id) => session.getNodeData(id))
					.filter((row): row is UiNodeDto => row?.decl_id?.startsWith('record:') === true)
			}))
	);
</script>

{#if inspector.length || outliner.length}
	<aside aria-label="Editor controls">
		{#each inspector as node (node.node_id)}
			<NodeInspector nodes={[node]} level={1} density="compact" />
		{/each}
		{#each outliner as collection (collection.id)}
			<section class="collection" aria-label={collection.label}>
				<h3>{collection.label}</h3>
				{#each collection.rows as row, index (row.node_id)}
					<OutlinerItem
						nodeId={row.node_id}
						labelOverride={`${row.meta.label} ${index + 1}`}
						siblingParentId={collection.id}
						mode="tree"
						renderNodeChildren={false} />
				{:else}
					<p>No records yet.</p>
				{/each}
			</section>
		{/each}
	</aside>
{/if}

<style>
	aside {
		inline-size: clamp(14rem, 30%, 21rem);
		flex: none;
		overflow: auto;
		min-block-size: 0;
		background: var(--gc-color-panel);
		border-inline-start: 1px solid var(--gc-color-outliner-border);
		padding: 0.3rem;
	}

	.collection {
		margin-block: 0.4rem;
		border: 1px solid var(--gc-color-outliner-border);
	}

	h3,
	p {
		margin: 0;
		padding: 0.35rem 0.5rem;
		font-size: 0.85rem;
	}

	h3 {
		background: var(--gc-color-header);
		font-weight: 600;
	}

	@container (max-width: 35rem) {
		aside {
			inline-size: 100%;
			max-block-size: 46%;
			border-inline-start: 0;
			border-block-start: 1px solid var(--gc-color-outliner-border);
		}
	}
</style>
