<script lang="ts">
	import ContextMenu from '../../common/ContextMenu.svelte';
	import NodeAddButton from '../../common/NodeAddButton.svelte';
	import type { ContextMenuItem } from '../../common/context-menu';
	import type { UiPresetMatrixCell } from '../../../generated/rust_protocol/UiPresetMatrixCell';
	import { openNodeContextMenu } from '../../../store/node-context-menu.svelte';
	import { openNodePickerModal } from '../../../store/node-picker-modal.svelte';
	import { appState } from '../../../store/workbench.svelte';
	import { sendMoveNodeIntent } from '../../../store/ui-intents';
	import plusIcon from '../../../style/icons/add.svg';
	import type { UiNodeDto } from '../../../types';
	import PresetMember from './PresetMember.svelte';
	import {
		isPresetMember,
		presetAncestor,
		presetChildren,
		presetMemberRows,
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
	const rows = $derived(presetMemberRows(graph, root));
	const members = $derived(rows.map(({ node }) => node).filter(isPresetMember));
	const pageSize = 48;
	let page = $state(1);
	const visibleRows = $derived(rows.slice((page - 1) * pageSize, page * pageSize));
	let cells = $state.raw<Map<string, UiPresetMatrixCell>>(new Map());
	let error = $state('');
	let menu = $state(false);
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
		const members = visibleRows.map(({ node }) => node).filter(isPresetMember);
		void owner?.currentHistoryStateId;
		void owner?.snapshotGeneration;
		cells = new Map();
		let cancelled = false;
		if (owner && presetId && members.length && currentPresetProject(owner, generation)) {
			void inspectPreset(owner, {
				kind: 'matrixCells',
				group: groupId,
				presets: [presetId],
				rows: members.map((member) => ({ member: member.uuid, target: null }))
			})
				.then((result) => {
					if (!cancelled && currentPresetProject(owner, generation))
						cells = new Map(
							members.map((member, index) => [member.uuid, result.columns[0][index]])
						);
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
			await editPreset(owner, {
				kind: 'addMember',
				source: result.node.uuid,
				destination: { kind: 'existingGroup', group: group.uuid }
			});
		} catch (issue) {
			if (currentPresetProject(owner, generation)) error = String(issue);
		} finally {
			busy = false;
		}
	}

	const populatedFolders = $derived.by(() => {
		const folders = new Set<number>();
		for (const { node } of visibleRows) {
			if (!cells.get(node.uuid)?.state) continue;
			let parent = graph?.parentById.get(node.node_id);
			while (parent !== undefined && parent !== root.node_id && !folders.has(parent)) {
				folders.add(parent);
				parent = graph?.parentById.get(parent);
			}
		}
		return folders;
	});

	const saveItems = $derived.by((): ContextMenuItem[] => {
		if (!preset || !session) return [];
		const owner = session;
		const presetId = preset.uuid;
		const generation = owner.projectGeneration;
		return members
			.filter((member) => !cells.get(member.uuid)?.local)
			.map((member) => ({
				id: member.uuid,
				label: member.meta.label,
				action: async () => {
					menu = false;
					if (!currentPresetProject(owner, generation) || preset?.uuid !== presetId) return;
					try {
						const result = await editPreset(owner, {
							kind: 'capture',
							preset: presetId,
							mode: { kind: 'manualSelection', members: [member.uuid], slots: [] }
						});
						if (result.kind === 'captured' && currentPresetProject(owner, generation))
							error = result.warnings.join(' ? ');
					} catch (issue) {
						if (currentPresetProject(owner, generation)) error = String(issue);
					}
				}
			}));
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

<section class="member-list" aria-label="Preset Member List">
	<header
		role="group"
		aria-label="Member list actions"
		ondragover={(event) => dragOver(event, root)}
		ondrop={(event) => void drop(event, root)}
		class:drop-on={dropOn === root.uuid}>
		<strong>Members</strong>
		{#if mode !== 'preview'}
			<button
				bind:this={addButton}
				type="button"
				aria-label="Add member"
				title="Add member"
				disabled={busy || (mode === 'preset' && !saveItems.length)}
				onclick={() => (mode === 'group' ? void addMember() : (menu = !menu))}>
				<img src={plusIcon} alt="" />
			</button>
			{#if mode === 'group'}
				<div title="Add member folder">
					<NodeAddButton
						node={root}
						items={root.creatable_user_items?.filter((item) => item.node_type === 'folder')} />
				</div>
			{:else}
				<ContextMenu
					bind:open={menu}
					items={saveItems}
					anchor={{ kind: 'element', element: addButton ?? null }} />
			{/if}
		{/if}
	</header>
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
							oncontextmenu={(event) => folderMenu(event, node)}
							onclick={() => session?.selectNode(node.node_id, 'REPLACE')}
							>{node.meta.label}</button>
					{:else}<div class="folder">{node.meta.label}</div>{/if}
				{/if}
			{:else if mode !== 'preset' || cells.get(node.uuid)?.state}
				<PresetMember member={node} {mode} {preset} cell={cells.get(node.uuid)} />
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
</section>

<style>
	.member-list {
		padding: 0.3rem;
		min-width: 0;
	}
	header,
	footer {
		display: flex;
		align-items: center;
		gap: 0.35rem;
		padding-block: 0.2rem;
	}
	header strong {
		margin-inline-end: auto;
	}
	header button {
		display: grid;
		place-items: center;
		padding: 0.2rem;
	}
	img {
		width: 0.9rem;
		height: 0.9rem;
	}
	.drop-on {
		outline: 1px solid var(--gc-preset-preview-local, #65d6e1);
	}
	.folder {
		padding: 0.2rem 0.35rem;
		font-weight: 600;
	}
</style>
