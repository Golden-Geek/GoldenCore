<script lang="ts">
	import { untrack } from 'svelte';
	import type { UiPresetMatrixCell } from '../../../generated/rust_protocol/UiPresetMatrixCell';
	import { openNodeContextMenu } from '../../../store/node-context-menu.svelte';
	import { openNodePickerModal } from '../../../store/node-picker-modal.svelte';
	import { appState } from '../../../store/workbench.svelte';
	import { sendMoveNodeIntent } from '../../../store/ui-intents';
	import plusIcon from '../../../style/icons/preset/plus.svg';
	import viewIcon from '../../../style/icons/preset/preview.svg';
	import type { UiNodeDto } from '../../../types';
	import PresetMember from './PresetMember.svelte';
	import NodeInspector from '../inspector/NodeInspector.svelte';
	import { getIconURLForNode } from '../../../store/node-types';
	import {
		isPresetMember,
		presetAncestor,
		presetChildren,
		presetMemberRows,
		presetMemberContainer,
		PRESET_MANAGER_TYPE
	} from './preset-model';
	import { currentPresetProject, editPreset, inspectPreset } from './preset-operations';

	let {
		root,
		group,
		preset = null,
		mode
	}: {
		root: UiNodeDto;
		group: UiNodeDto;
		preset?: UiNodeDto | null;
		mode: 'group' | 'preset' | 'preview';
	} = $props();
	const session = $derived(appState.session);
	const graph = $derived(session?.graph.state ?? null);
	const allRows = $derived(presetMemberRows(graph, root));
	const localMembers = $derived.by(() => {
		const members = new Map<string, boolean>();
		for (const row of presetChildren(graph, container)) {
			const children = presetChildren(graph, row);
			const reference = children.find((child) => child.decl_id === 'member');
			const value = reference?.data.kind === 'parameter' ? reference.data.param.value : null;
			if (value?.kind === 'reference') {
				members.set(
					value.uuid,
					children.some(({ decl_id }) =>
						['recall_mode', 'recall_percentage', 'options'].includes(decl_id)
					)
				);
			}
		}
		return members;
	});
	const rows = $derived.by(() => {
		if (!preset || showInherited) return allRows;
		const visible = new Set<number>();
		for (const { node } of allRows) {
			if (!localMembers.has(node.uuid)) continue;
			visible.add(node.node_id);
			let parent = graph?.parentById.get(node.node_id);
			while (parent !== undefined && parent !== root.node_id && !visible.has(parent)) {
				visible.add(parent);
				parent = graph?.parentById.get(parent);
			}
		}
		return allRows.filter(({ node }) => visible.has(node.node_id));
	});
	const pageSize = 48;
	let page = $state(1);
	const visibleRows = $derived(rows.slice((page - 1) * pageSize, page * pageSize));
	const scope = $derived((session?.projectGeneration ?? '') + '/' + (preset?.uuid ?? ''));
	const requested = $derived(
		visibleRows
			.map(({ node }) => node)
			.filter(isPresetMember)
			.map((node) => node.uuid)
			.join(',')
	);
	let response = $state.raw<{ scope: string; cells: Map<string, UiPresetMatrixCell> }>();
	const cells = $derived(response?.scope === scope ? response?.cells : undefined);
	const container = $derived(preset ? presetMemberContainer(graph, preset) : root);
	const ready = $derived(session?.status === 'connected' && !session.loading.visible);
	let showInherited = $state(false);
	let error = $state('');
	let addButton = $state<HTMLButtonElement>();
	let busy = $state(false);
	let dragging = $state<UiNodeDto | null>(null);
	let dropOn = $state<string | null>(null);

	$effect(() => {
		void root.uuid;
		void preset?.uuid;
		page = 1;
	});
	$effect(() => {
		const owner = session;
		const generation = owner?.projectGeneration ?? null;
		const presetId = preset?.uuid;
		const groupId = group.uuid;
		const identity = scope;
		const memberIds = requested ? requested.split(',') : [];
		void owner?.currentHistoryStateId;
		void owner?.snapshotGeneration;
		let cancelled = false;
		if (owner && presetId && memberIds.length && ready) {
			void untrack(() =>
				inspectPreset(owner, {
					kind: 'matrixCells',
					group: groupId,
					presets: [presetId],
					rows: memberIds.map((member) => ({ member, target: null }))
				})
			)
				.then((result) => {
					if (!cancelled && currentPresetProject(owner, generation)) {
						response = {
							scope: identity,
							cells: new Map(memberIds.map((id, index) => [id, result.columns[0][index]]))
						};
					}
				})
				.catch((issue) => {
					if (!cancelled) error = String(issue);
				});
		}
		return () => {
			cancelled = true;
		};
	});
	$effect(() => {
		if (page > 1 && rows.length <= (page - 1) * pageSize)
			page = Math.max(1, Math.ceil(rows.length / pageSize));
	});

	async function addMember() {
		const owner = session;
		const activeGraph = graph;
		const generation = owner?.projectGeneration ?? null;
		if (!owner || !activeGraph || activeGraph.rootId === null || busy) return;
		const parent = activeGraph.nodesById.get(activeGraph.rootId);
		if (!parent) return;
		const result = await openNodePickerModal({
			rootNode: parent,
			title: 'Add preset member',
			anchorElement: addButton,
			clearable: false,
			nodeVisibilityFilter: (node) => !presetAncestor(activeGraph, node, PRESET_MANAGER_TYPE)
		});
		if (result.kind !== 'pick' || !currentPresetProject(owner, generation)) return;
		busy = true;
		error = '';
		try {
			const resultEdit = preset
				? ({
						kind: 'saveSource',
						preset: preset.uuid,
						source: result.node.uuid,
						add_to_group: true
					} as const)
				: ({
						kind: 'addMember',
						source: result.node.uuid,
						destination: { kind: 'existingGroup', group: group.uuid }
					} as const);
			await editPreset(owner, resultEdit);
		} catch (issue) {
			if (currentPresetProject(owner, generation)) error = String(issue);
		} finally {
			busy = false;
		}
	}

	function showsState(uuid: string) {
		const cell = cells?.get(uuid);
		return localMembers.get(uuid) || (!!cell?.state && (showInherited || cell.local));
	}

	const populatedFolders = $derived.by(() => {
		const folders = new Set<number>();
		for (const { node } of visibleRows) {
			if (!showsState(node.uuid)) continue;
			let parent = graph?.parentById.get(node.node_id);
			while (parent !== undefined && parent !== root.node_id && !folders.has(parent)) {
				folders.add(parent);
				parent = graph?.parentById.get(parent);
			}
		}
		return folders;
	});

	function startDrag(event: DragEvent, node: UiNodeDto) {
		if (mode !== 'group' || !event.dataTransfer) return;
		dragging = node;
		event.dataTransfer.effectAllowed = 'move';
		event.dataTransfer.setData('text/plain', node.meta.label);
	}
	function endDrag() {
		dragging = null;
		dropOn = null;
	}
	function dragOver(event: DragEvent, node: UiNodeDto) {
		if (!dragging || dragging.uuid === node.uuid || mode !== 'group') return;
		event.preventDefault();
		if (event.dataTransfer) event.dataTransfer.dropEffect = 'move';
		dropOn = node.uuid;
	}
	async function drop(event: DragEvent, target: UiNodeDto) {
		const source = dragging;
		endDrag();
		if (!graph || !source || source.uuid === target.uuid) return;
		event.preventDefault();
		const destination =
			target.node_type === 'folder' ? target.node_id : graph.parentById.get(target.node_id);
		if (destination === undefined) return;
		const siblings = graph.childrenById.get(destination) ?? [];
		const bounds = (event.currentTarget as HTMLElement).getBoundingClientRect();
		const precedes = event.clientY < bounds.top + bounds.height / 2;
		const after =
			target.node_type === 'folder'
				? siblings.filter((id) => id !== source.node_id).at(-1)
				: precedes
					? siblings
							.slice(0, siblings.indexOf(target.node_id))
							.filter((id) => id !== source.node_id)
							.at(-1)
					: target.node_id;
		try {
			await sendMoveNodeIntent(source.node_id, destination, after);
		} catch (issue) {
			error = String(issue);
		}
	}

	function folderMenu(event: MouseEvent, node: UiNodeDto) {
		event.preventDefault();
		event.stopPropagation();
		openNodeContextMenu(node.node_id, event.clientX, event.clientY);
	}
</script>

<section
	class="member-list"
	aria-label="Preset Member List"
	class:drop-on={dropOn === root.uuid}
	ondragover={(event) => {
		if (!event.defaultPrevented) dragOver(event, root);
	}}
	ondrop={(event) => {
		if (!event.defaultPrevented) void drop(event, root);
	}}>
	{#if container}
		<NodeInspector
			nodes={[container]}
			level={1}
			includeChildren={false}
			{headerActions}
			content={memberRows} />
	{/if}
</section>

{#snippet headerActions()}
	<div class="member-actions" role="group" aria-label="Member list actions">
		{#if preset}
			<button
				class="icon"
				type="button"
				aria-label="Show inherited members"
				title="Show inherited members"
				aria-pressed={showInherited}
				onclick={() => {
					showInherited = !showInherited;
				}}>
				<img src={viewIcon} alt="" />
			</button>
		{/if}
		<button
			class="icon"
			bind:this={addButton}
			type="button"
			aria-label="Add member"
			title="Add member"
			disabled={busy}
			onclick={() => void addMember()}><img src={plusIcon} alt="" /></button>
	</div>
{/snippet}

{#snippet memberRows()}
	{#each visibleRows as { node, depth } (node.uuid)}
		<div
			role="group"
			style:padding-inline-start={depth * 0.7 + 'rem'}
			draggable={mode === 'group'}
			class:drop-on={dropOn === node.uuid}
			ondragstart={(event) => startDrag(event, node)}
			ondragend={endDrag}
			ondragover={(event) => dragOver(event, node)}
			ondrop={(event) => void drop(event, node)}>
			{#if node.node_type === 'folder'}
				{#if mode === 'group' || mode === 'preview' || populatedFolders.has(node.node_id)}
					{#if mode === 'group'}
						<button
							class="folder"
							type="button"
							data-local-context-menu
							data-node-id={node.node_id}
							oncontextmenu={(event) => folderMenu(event, node)}
							onclick={() => session?.selectNode(node.node_id, 'REPLACE')}
							><img src={getIconURLForNode(node)} alt="" />{node.meta.label}</button>
					{:else}<div class="folder">
							<img src={getIconURLForNode(node)} alt="" />{node.meta.label}
						</div>{/if}
				{/if}
			{:else if !preset || showsState(node.uuid)}
				<PresetMember member={node} {mode} {preset} cell={cells?.get(node.uuid)} />
			{/if}
		</div>
	{/each}
	{#if rows.length > pageSize}
		<footer>
			<button type="button" disabled={page === 1} onclick={() => page--}>Previous members</button>
			<button type="button" disabled={page * pageSize >= rows.length} onclick={() => page++}
				>More members</button>
		</footer>
	{/if}
	{#if error}<p role="alert">{error}</p>{/if}
{/snippet}

<style>
	.member-list {
		padding: 0.3rem;
		min-width: 0;
	}
	.member-actions,
	footer {
		display: flex;
		align-items: center;
		gap: 0.35rem;
		padding-block: 0.2rem;
	}
	.member-actions button {
		display: grid;
		place-items: center;
		padding: 0.2rem;
	}
	.member-actions .icon {
		border: 0;
		border-radius: 0.4rem;
		background: transparent;
		filter: saturate(0.25);
	}
	.member-actions .icon[aria-pressed='true'] {
		background: var(--gc-color-control-bg, #343c4a);
	}
	img {
		width: 0.9rem;
		height: 0.9rem;
	}
	.drop-on {
		outline: 1px solid var(--gc-preset-preview-local, #65d6e1);
	}
	.folder {
		display: flex;
		align-items: center;
		gap: 0.25rem;
		padding: 0.2rem 0.35rem;
		font-weight: 600;
	}
</style>
