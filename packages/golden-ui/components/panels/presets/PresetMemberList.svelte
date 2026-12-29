<script lang="ts">
	import { untrack } from 'svelte';
	import type { UiPresetMatrixCell } from '../../../generated/rust_protocol/UiPresetMatrixCell';
	import { openNodeContextMenu } from '../../../store/node-context-menu.svelte';
	import { openNodePickerModal } from '../../../store/node-picker-modal.svelte';
	import { appState } from '../../../store/workbench.svelte';
	import { sendCreateUserItemIntent, sendMoveNodeIntent } from '../../../store/ui-intents';
	import presetIcon from '../../../style/icons/node/preset.svg';
	import addFolderIcon from '../../../style/icons/preset/add-folder.svg';
	import inheritIcon from '../../../style/icons/preset/inherit.svg';
	import plusIcon from '../../../style/icons/preset/plus.svg';
	import viewIcon from '../../../style/icons/preset/preview.svg';
	import type { UiNodeDto } from '../../../types';
	import PresetMember from './PresetMember.svelte';
	import PresetNodeLabel from './PresetNodeLabel.svelte';
	import Arrow from '../../common/Arrow.svelte';
	import ContextMenu from '../../common/ContextMenu.svelte';
	import type { ContextMenuItem } from '../../common/context-menu';
	import NodeInspector from '../inspector/NodeInspector.svelte';
	import {
		canDragOutlinerNode,
		outlinerRowDropZone,
		resolveOutlinerDropTarget,
		type OutlinerDropTarget
	} from '../outliner/drag-drop';
	import { getContainerColorForNode, getIconURLForNode } from '../../../store/node-types';
	import {
		isPresetMember,
		isPresetNode,
		presetAncestor,
		presetChildren,
		presetMemberRows,
		presetMemberContainer,
		visiblePresetMemberRows,
		PRESET_GROUP_TYPE,
		PRESET_MANAGER_TYPE,
		PRESET_TYPE
	} from './preset-model';
	import { presetItems } from './preset-context-menu';
	import { currentPresetProject, editPreset, inspectPreset } from './preset-operations';

	const memberViews = [
		{ icon: presetIcon, label: 'This preset', next: 'Show inherited members' },
		{ icon: inheritIcon, label: 'Preset and inherited', next: 'Show all group members' },
		{ icon: viewIcon, label: 'All group members', next: 'Show only this preset' }
	];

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
	let collapsedFolders = $state.raw(new Set<string>());
	const localMembers = $derived.by(() => {
		const members = new Map<string, boolean>();
		for (const { uuid, children } of memberOverrides(overrides)) {
			members.set(
				uuid,
				children.some(({ decl_id }) =>
					['recall_mode', 'recall_percentage', 'options'].includes(decl_id)
				)
			);
		}
		return members;
	});
	const matchingRows = $derived.by(() => {
		if (!preset || memberView === 2) return allRows;
		const members = new Set(localMembers.keys());
		if (memberView === 1) {
			for (let parent = parentPreset(preset); parent; parent = parentPreset(parent)) {
				for (const { uuid } of memberOverrides(presetMemberContainer(graph, parent))) {
					members.add(uuid);
				}
			}
		}
		const visible = new Set<number>();
		for (const { node } of allRows) {
			if (!members.has(node.uuid)) continue;
			visible.add(node.node_id);
			let parent = graph?.parentById.get(node.node_id);
			while (parent !== undefined && parent !== root.node_id && !visible.has(parent)) {
				visible.add(parent);
				parent = graph?.parentById.get(parent);
			}
		}
		return allRows.filter(({ node }) => visible.has(node.node_id));
	});
	const rows = $derived(visiblePresetMemberRows(matchingRows, collapsedFolders));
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
	const overrides = $derived(presetMemberContainer(graph, preset));
	const ready = $derived(session?.status === 'connected' && !session.loading.visible);
	let busy = $state(false);
	const captureDisabled = $derived(!ready || busy || !!session?.hasActiveEditSession);
	const presetsRoot = $derived(
		presetChildren(graph, group).find((node) => node.decl_id === 'presets')
	);
	const hasCaptureDestination = $derived(
		!!preset || presetChildren(graph, presetsRoot).some(isPresetNode)
	);
	const captureMembers = $derived(
		matchingRows.flatMap(({ node }) => (isPresetMember(node) ? [node.uuid] : []))
	);
	const canAddAll = $derived(hasCaptureDestination && captureMembers.length > 0);
	let captureMenu = $state.raw<{ anchor: HTMLElement; items: readonly ContextMenuItem[] }>();
	let memberView = $state(0);
	let error = $state('');
	let addButton = $state<HTMLButtonElement>();
	let addingFolder = $state(false);
	const folderItem = $derived(
		mode === 'group'
			? root.creatable_user_items.find((item) => item.node_type === 'folder')
			: undefined
	);
	let dragging = $state.raw<{ node: number; generation: number } | null>(null);
	let dropTarget = $state.raw<OutlinerDropTarget | null>(null);

	$effect(() => {
		void root.uuid;
		void session?.snapshotGeneration;
		collapsedFolders = new Set();
		endDrag();
	});

	$effect(() => {
		void root.uuid;
		void preset?.uuid;
		void memberView;
		page = 1;
		captureMenu = undefined;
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

	function captureItem(member?: string): ContextMenuItem {
		const owner = session;
		const generation = owner?.projectGeneration ?? null;
		const groupId = group.uuid;
		const members = member ? [member] : captureMembers;
		const all = !member && (!preset || memberView === 2);
		const action = (destination: string): ContextMenuItem => ({
			action: async () => {
				if (
					!owner ||
					busy ||
					owner.hasActiveEditSession ||
					!currentPresetProject(owner, generation)
				)
					return;
				const activeGraph = owner.graph.state;
				const target = activeGraph.nodesById.getByUuid(destination);
				if (presetAncestor(activeGraph, target, PRESET_GROUP_TYPE)?.uuid !== groupId) return;
				busy = true;
				error = '';
				try {
					const result = await editPreset(owner, {
						kind: 'capture',
						preset: destination,
						mode: all ? { kind: 'includeAll' } : { kind: 'manualSelection', members, slots: [] }
					});
					if (result.kind === 'captured' && currentPresetProject(owner, generation))
						for (const warning of result.warnings)
							owner.appendUiLogRecord('warning', 'preset', warning);
				} catch (issue) {
					if (currentPresetProject(owner, generation)) error = String(issue);
				} finally {
					busy = false;
				}
			}
		});
		return {
			id: member ? 'preset-add-member' : 'preset-add-all',
			label: member ? 'Add to Preset' : 'Add All',
			icon: plusIcon,
			disabled: captureDisabled,
			...(preset
				? action(preset.uuid)
				: { submenu: graph ? presetItems(graph, presetsRoot, (node) => action(node.uuid)) : [] })
		};
	}

	function addToPreset(event: MouseEvent & { currentTarget: HTMLElement }, member?: string) {
		const item = captureItem(member);
		if (item.submenu) captureMenu = { anchor: event.currentTarget, items: item.submenu };
		else void item.action?.(event, item);
	}

	function captureContextMenu(event: MouseEvent, node: UiNodeDto, item: ContextMenuItem) {
		event.preventDefault();
		event.stopPropagation();
		const bounds = event.target instanceof Element ? event.target.getBoundingClientRect() : null;
		const x = event.clientX || event.clientY ? event.clientX : (bounds?.left ?? 0);
		const y = event.clientX || event.clientY ? event.clientY : (bounds?.bottom ?? 0);
		openNodeContextMenu(node.node_id, x, y, { additionalItems: [item] });
	}

	function showsState(uuid: string) {
		const cell = cells?.get(uuid);
		return localMembers.get(uuid) || (!!cell?.state && (cell.local || memberView === 1));
	}

	function* memberOverrides(container: UiNodeDto | undefined) {
		for (const row of presetChildren(graph, container)) {
			const children = presetChildren(graph, row);
			const reference = children.find((child) => child.decl_id === 'member');
			const value = reference?.data.kind === 'parameter' ? reference.data.param.value : null;
			if (value?.kind === 'reference') yield { uuid: value.uuid, children };
		}
	}

	function parentPreset(node: UiNodeDto) {
		const parent = graph?.parentById.get(node.node_id);
		return parent === undefined
			? null
			: presetAncestor(graph, graph?.nodesById.get(parent), PRESET_TYPE);
	}

	async function addFolder() {
		if (!ready || !folderItem || addingFolder) return;
		addingFolder = true;
		try {
			await sendCreateUserItemIntent(root.node_id, folderItem);
		} finally {
			addingFolder = false;
		}
	}

	function toggleFolder(uuid: string) {
		const next = new Set(collapsedFolders);
		if (!next.delete(uuid)) next.add(uuid);
		collapsedFolders = next;
	}

	function startDrag(event: DragEvent, node: UiNodeDto) {
		if (mode !== 'group' || !session || !event.dataTransfer || !canDragOutlinerNode(graph, node))
			return;
		dragging = { node: node.node_id, generation: session.snapshotGeneration };
		event.dataTransfer.effectAllowed = 'move';
		event.dataTransfer.setData('text/plain', node.meta.label);
	}
	function endDrag() {
		dragging = null;
		dropTarget = null;
	}
	function resolveDrop(event: DragEvent, node: UiNodeDto) {
		if (!dragging || mode !== 'group' || dragging.generation !== session?.snapshotGeneration)
			return null;
		let zone = node.node_id === root.node_id ? 'inside' : outlinerRowDropZone(event);
		if (zone === 'inside' && node.node_type !== 'folder') {
			const bounds = (event.currentTarget as HTMLElement).getBoundingClientRect();
			zone = event.clientY < bounds.top + bounds.height / 2 ? 'before' : 'after';
		}
		return resolveOutlinerDropTarget(graph, dragging.node, node.node_id, zone);
	}
	function dragOver(event: DragEvent, node: UiNodeDto) {
		if (!dragging) return;
		event.stopPropagation();
		dropTarget = resolveDrop(event, node);
		if (!dropTarget) return;
		event.preventDefault();
		if (event.dataTransfer) event.dataTransfer.dropEffect = 'move';
	}
	async function drop(event: DragEvent, target: UiNodeDto) {
		const source = dragging;
		if (!source) return;
		event.stopPropagation();
		const destination = resolveDrop(event, target);
		endDrag();
		if (!destination) return;
		event.preventDefault();
		await sendMoveNodeIntent(
			source.node,
			destination.newParentId,
			destination.newPrevSiblingId ?? undefined
		);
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
	class:drop-on={dropTarget?.hoverNodeId === root.node_id}
	ondragover={(event) => {
		if (!event.defaultPrevented) dragOver(event, root);
	}}
	ondragleave={(event) => {
		if (
			!(event.relatedTarget instanceof Node) ||
			!event.currentTarget.contains(event.relatedTarget)
		) {
			dropTarget = null;
		}
	}}
	ondrop={(event) => {
		if (!event.defaultPrevented) void drop(event, root);
	}}>
	<NodeInspector
		nodes={[overrides ?? root]}
		level={1}
		includeChildren={false}
		{headerActions}
		content={memberRows} />
</section>

<ContextMenu
	open={!!captureMenu}
	items={captureMenu?.items}
	anchor={captureMenu ? { kind: 'element', element: captureMenu.anchor } : null}
	onClose={() => {
		captureMenu = undefined;
	}} />

{#snippet headerActions()}
	{@const showCapture = mode !== 'preview' && canAddAll}
	<div
		class="member-actions"
		role="group"
		aria-label="Member list actions"
		data-local-context-menu={showCapture ? '' : undefined}
		oncontextmenu={showCapture
			? (event) => captureContextMenu(event, preset ?? group, captureItem())
			: undefined}>
		{#if preset}
			{@const view = memberViews[memberView]}
			<button
				class="icon"
				type="button"
				aria-label={view.next}
				title={`${view.label} · ${view.next}`}
				class:active={memberView !== 0}
				onclick={() => {
					memberView = (memberView + 1) % memberViews.length;
				}}>
				<img src={view.icon} alt="" />
			</button>
		{/if}
		{#if folderItem}
			<button
				class="icon"
				type="button"
				aria-label="Add folder"
				title="Add folder"
				disabled={!ready || addingFolder}
				onclick={() => void addFolder()}><img src={addFolderIcon} alt="" /></button>
		{/if}
		{#if showCapture}
			<button
				type="button"
				aria-haspopup={preset ? undefined : 'menu'}
				title="Add all members in this view at their current values"
				disabled={captureDisabled}
				onclick={(event) => addToPreset(event)}>Add All</button>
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
		{@const dropZone = dropTarget?.hoverNodeId === node.node_id ? dropTarget.zone : undefined}
		{@const cell = cells?.get(node.uuid)}
		{@const canCapture =
			hasCaptureDestination &&
			isPresetMember(node) &&
			(mode === 'group' ||
				(mode === 'preset' && memberView === 2 && cell && !cell.state && !cell.missing))}
		<div
			role="group"
			data-member-node={node.node_id}
			style:padding-inline-start={`${depth * 0.7 + (depth > 0 && node.node_type !== 'folder' ? 1.9 : 0)}rem`}
			draggable={mode === 'group' && canDragOutlinerNode(graph, node)}
			class:drop-on={dropZone === 'inside'}
			class:drop-before={dropZone === 'before'}
			class:drop-after={dropZone === 'after'}
			ondragstart={(event) => startDrag(event, node)}
			ondragend={endDrag}
			ondragover={(event) => dragOver(event, node)}
			ondrop={(event) => void drop(event, node)}>
			{#if node.node_type === 'folder'}
				<div
					class="folder"
					style:--folder-color={node.meta.presentation?.color
						? getContainerColorForNode(node)
						: undefined}>
					{#if graph?.childrenById.get(node.node_id)?.length}
						{@const open = !collapsedFolders.has(node.uuid)}
						<button
							class="folder-toggle"
							type="button"
							aria-expanded={open}
							aria-label={`${open ? 'Collapse' : 'Expand'} ${node.meta.label}`}
							onclick={() => toggleFolder(node.uuid)}>
							<Arrow direction={open ? 'down' : 'right'} color="currentColor" />
						</button>
					{/if}
					<PresetNodeLabel
						{node}
						icon={getIconURLForNode(node)}
						oncontextmenu={mode === 'group' ? (event) => folderMenu(event, node) : undefined} />
				</div>
			{:else if !preset || memberView === 2 || showsState(node.uuid)}
				<PresetMember
					member={node}
					{mode}
					{preset}
					{cell}
					addToPreset={canCapture ? (event) => addToPreset(event, node.uuid) : undefined}
					addDisabled={captureDisabled}
					oncontextmenu={canCapture
						? (event) => captureContextMenu(event, node, captureItem(node.uuid))
						: undefined}
					hasLocalOptions={localMembers.get(node.uuid)} />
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
	.member-actions .icon.active {
		background: var(--gc-color-control-bg, #343c4a);
	}
	img {
		width: 0.9rem;
		height: 0.9rem;
	}
	.drop-on {
		outline: 1px solid var(--gc-preset-preview-local, #65d6e1);
	}
	.drop-before {
		box-shadow: inset 0 2px var(--gc-preset-preview-local, #65d6e1);
	}
	.drop-after {
		box-shadow: inset 0 -2px var(--gc-preset-preview-local, #65d6e1);
	}
	.folder {
		display: flex;
		align-items: center;
		gap: 0.25rem;
		padding: 0.2rem 0.35rem;
		border-radius: 0.35rem;
		background-color: color-mix(in srgb, var(--folder-color, transparent) 16%, transparent);
		font-weight: 600;
	}
	.folder-toggle {
		display: inline-flex;
		padding: 0;
		border: 0;
		background: transparent;
	}
</style>
