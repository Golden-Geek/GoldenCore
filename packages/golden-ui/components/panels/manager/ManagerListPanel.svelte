<script lang="ts">
	import { tick, type Component } from 'svelte';
	import NodeAddButton from '../../common/NodeAddButton.svelte';
	import OutlinerItem from '../outliner/OutlinerItem.svelte';
	import { canDragOutlinerNode } from '../outliner/drag-drop';
	import { createOutlinerHierarchyDrag } from '../outliner/hierarchy-drag.svelte';
	import TreeRows from '../outliner/TreeRows.svelte';
	import type { NodeActivation, NodeSelectionInput } from '../outliner/node-selection';
	import { createOutlinerProjection } from '../outliner/visible-rows';
	import { createNodeOpenness } from '../outliner/openness.svelte';
	import type { GraphState } from '../../../store/graph.svelte';
	import { appState } from '../../../store/workbench.svelte';
	import type { NodeId, UiCreatableUserItem, UiNodeDto } from '../../../types';

	type ManagerNodePredicate = (candidate: UiNodeDto | null) => candidate is UiNodeDto;
	type ManagerChildrenPredicate = (candidate: UiNodeDto) => boolean;
	type ManagerNodeSearchText = (candidate: UiNodeDto) => string;

	const defaultSearchText: ManagerNodeSearchText = (candidate) =>
		`${candidate.meta.label} ${candidate.meta.short_name} ${candidate.node_type} ${candidate.user_item_kind}`.toLowerCase();

	let {
		managerNodeType = null,
		managerNode: explicitManagerNode = null,
		addTargetNode: explicitAddTargetNode = null,
		addItems = undefined,
		createDisabled = false,
		searchPlaceholder = 'Search...',
		missingMessage = 'Manager not found in the current graph.',
		emptyMessage = 'No items available.',
		rootDropMessage = 'Drop here to move into this manager.',
		addButtonTitle = 'Add item',
		rowSupplementComponent: RowSupplementComponent = null,
		isTreeNode,
		canRenderNodeChildren = (_candidate: UiNodeDto) => false,
		canCreateNodeChildren = (_candidate: UiNodeDto) => true,
		nodeSearchText = defaultSearchText,
		extraNodeFilter = null,
		initiallyExpandedDepth = 5,
		allowDragDrop = true,
		nodeDraggable = null,
		nodeSourceDraggable = null,
		onCreateItem = undefined,
		onSelectNode = undefined,
		onNodeDragStartData = undefined,
		showSessionSelection = true,
		query = $bindable('')
	} = $props<{
		managerNodeType?: string | null;
		managerNode?: UiNodeDto | null;
		addTargetNode?: UiNodeDto | null;
		addItems?: readonly UiCreatableUserItem[] | undefined;
		createDisabled?: boolean;
		searchPlaceholder?: string;
		missingMessage?: string;
		emptyMessage?: string;
		rootDropMessage?: string;
		addButtonTitle?: string;
		rowSupplementComponent?: Component<{ node: UiNodeDto }> | null;
		isTreeNode: ManagerNodePredicate;
		canRenderNodeChildren?: ManagerChildrenPredicate;
		/** Present child Add/Paste only on rows whose children this manager edits. */
		canCreateNodeChildren?: ManagerChildrenPredicate;
		nodeSearchText?: ManagerNodeSearchText;
		/** Additional predicate ANDed with the search-text match, e.g. a category filter. */
		extraNodeFilter?: ManagerChildrenPredicate | null;
		initiallyExpandedDepth?: number;
		allowDragDrop?: boolean;
		nodeDraggable?: ((candidate: UiNodeDto) => boolean) | null;
		/** Enables reference/source drags without granting hierarchy mutation. */
		nodeSourceDraggable?: ((candidate: UiNodeDto) => boolean) | null;
		onCreateItem?: (parent: UiNodeDto, item: UiCreatableUserItem) => void | Promise<void>;
		onSelectNode?: NodeActivation;
		onNodeDragStartData?: (node: UiNodeDto, event: DragEvent) => void;
		showSessionSelection?: boolean;
		query?: string;
	}>();

	let session = $derived(appState.session);
	let graphState = $derived(session?.graph.state ?? null);
	let selectedNodeId = $derived(session?.selectedNodeId ?? null);
	let treeElement = $state<HTMLDivElement | null>(null);
	let virtualRows = $state<ReturnType<typeof TreeRows>>();
	export const navigateTree = (key: string, input?: Partial<NodeSelectionInput>) =>
		virtualRows?.navigate(key, input);
	export const enterTree = () => virtualRows?.enter();
	export const focusTreeNode = (id: NodeId) => virtualRows?.focusNode(id);
	let opennessScope = $derived({ session, generation: session?.snapshotGeneration });
	const openness = createNodeOpenness(
		() => graphState,
		() => opennessScope
	);
	export const setNodeExpanded = openness.setExpanded;

	const findManagerRoot = (graph: GraphState | null): UiNodeDto | null => {
		if (!graph || graph.rootId === null) {
			return null;
		}

		const topLevelNodeIds = graph.childrenById.get(graph.rootId) ?? [];
		for (const childNodeId of topLevelNodeIds) {
			const childNode = graph.nodesById.get(childNodeId) ?? null;
			if (managerNodeType !== null && childNode?.node_type === managerNodeType) {
				return childNode;
			}
		}

		return null;
	};

	const findVisibleTreeNodeId = (
		graph: GraphState | null,
		nodeId: NodeId | null
	): NodeId | null => {
		if (!graph || nodeId === null) {
			return null;
		}

		let currentNodeId: NodeId | undefined = nodeId;
		while (currentNodeId !== undefined) {
			const currentNode = graph.nodesById.get(currentNodeId) ?? null;
			if (isTreeNode(currentNode)) {
				return currentNodeId;
			}
			currentNodeId = graph.parentById.get(currentNodeId);
		}

		return null;
	};

	let managerNode = $derived(
		explicitManagerNode === null
			? findManagerRoot(graphState)
			: (graphState?.nodesById.get(explicitManagerNode.node_id) ?? null)
	);
	let addTargetNode = $derived(explicitAddTargetNode ?? managerNode);
	let focusedNodeId = $derived(findVisibleTreeNodeId(graphState, selectedNodeId));
	const projectRows = createOutlinerProjection();
	let itemNodes = $derived.by((): UiNodeDto[] => {
		if (!graphState || !managerNode) {
			return [];
		}

		const lookup = projectRows.lookup(graphState.nodesById);
		return managerNode.children
			.map((childNodeId: NodeId) => lookup.get(childNodeId) ?? null)
			.filter(isTreeNode);
	});
	const nodeFilter = (candidate: UiNodeDto): boolean => {
		if (!isTreeNode(candidate)) {
			return false;
		}
		if (extraNodeFilter && !extraNodeFilter(candidate)) {
			return false;
		}
		const normalizedQuery = query.trim().toLowerCase();
		return (
			normalizedQuery.length === 0 ||
			nodeSearchText(candidate).toLowerCase().includes(normalizedQuery)
		);
	};
	let rows = $derived.by(() => {
		if (!graphState || !managerNode) {
			projectRows.clear();
			return [];
		}
		return projectRows({
			graph: graphState,
			roots: itemNodes.map((node) => ({
				nodeId: node.node_id,
				parentId: managerNode?.node_id ?? null,
				level: 0,
				indent: 0
			})),
			opennessByNodeId: openness.overrides,
			autoExpandAncestorNodeIds: new Set(),
			initiallyExpandedDepth,
			canRenderChildren: canRenderNodeChildren,
			rowVisible: isTreeNode,
			matchesQuery: query.trim() || extraNodeFilter ? nodeFilter : undefined
		});
	});

	const isManagerRowTarget = (target: EventTarget | null): boolean => {
		return target instanceof Element && target.closest('.outliner-item-content') !== null;
	};

	const canDragNode = (candidate: UiNodeDto): boolean => {
		return (
			allowDragDrop &&
			(nodeDraggable
				? nodeDraggable(candidate)
				: canDragOutlinerNode(graphState ?? null, candidate))
		);
	};

	const drag = createOutlinerHierarchyDrag({
		session: () => session,
		root: () => managerNode?.node_id ?? null,
		rows: () => rows,
		canDrag: canDragNode,
		usesSessionSelection: () => showSessionSelection
	});
	let isRootDropActive = $derived(
		managerNode !== null && drag.target?.hoverNodeId === managerNode.node_id
	);

	const handleNodeDragStart = (node: UiNodeDto, event: DragEvent): void => {
		onNodeDragStartData?.(node, event);
		drag.start(node);
	};

	const handleRootDragOver = (event: DragEvent): void => {
		if (managerNode && !isManagerRowTarget(event.target)) drag.over(managerNode, event, 'inside');
	};

	const handleRootDrop = (event: DragEvent): void => {
		if (managerNode && !isManagerRowTarget(event.target))
			void drag.drop(managerNode, event, 'inside');
	};

	const handleRootDragLeave = (event: DragEvent): void => {
		if (!isRootDropActive) {
			return;
		}
		const nextTarget = event.relatedTarget;
		if (nextTarget instanceof Node && event.currentTarget instanceof HTMLElement) {
			if (event.currentTarget.contains(nextTarget)) {
				return;
			}
		}
		drag.clearTarget();
	};

	const handleBackgroundPointerDown = (event: PointerEvent): void => {
		if (!managerNode || isManagerRowTarget(event.target)) {
			return;
		}
		if (event.button !== 0 && event.button !== 2) {
			return;
		}
		session?.selectNode(managerNode.node_id, 'REPLACE');
	};

	const createItem = (item: UiCreatableUserItem): void | Promise<void> => {
		if (!addTargetNode || !onCreateItem) {
			return;
		}
		return onCreateItem(addTargetNode, item);
	};

	$effect(() => {
		query;
		if (!treeElement || focusedNodeId === null) {
			return;
		}

		const target = focusedNodeId;
		void tick().then(() => {
			if (target === focusedNodeId) virtualRows?.reveal(target);
		});
	});
</script>

<svelte:window ondragend={drag.end} />

<div class="manager-list-panel">
	<div class="manager-list-header">
		<input
			type="search"
			placeholder={searchPlaceholder}
			class="manager-list-search"
			bind:value={query}
			onkeydown={(event) => {
				if (event.key === 'ArrowDown') {
					event.preventDefault();
					void enterTree();
				}
			}} />
		{#if addTargetNode}
			<div class="manager-list-add-button" title={addButtonTitle}>
				<NodeAddButton
					node={addTargetNode}
					items={addItems}
					disabled={createDisabled}
					onCreateItem={onCreateItem ? createItem : undefined} />
			</div>
		{/if}
	</div>

	<div
		class="manager-list-content"
		class:root-drop-active={isRootDropActive}
		role="tree"
		aria-multiselectable="true"
		aria-label="Manager items"
		tabindex="-1"
		data-node-id={managerNode?.node_id ?? undefined}
		bind:this={treeElement}
		onpointerdown={handleBackgroundPointerDown}
		ondragover={handleRootDragOver}
		ondrop={(event) => {
			void handleRootDrop(event);
		}}
		ondragleave={handleRootDragLeave}>
		{#if !managerNode}
			<div class="manager-list-empty">{missingMessage}</div>
		{:else if itemNodes.length === 0}
			<div class="manager-list-empty">
				{#if isRootDropActive}
					{rootDropMessage}
				{:else}
					{emptyMessage}
				{/if}
			</div>
		{:else if rows.length === 0}
			<div class="manager-list-empty">No matching items.</div>
		{/if}
		{#if managerNode}
			<TreeRows
				bind:this={virtualRows}
				{rows}
				selectedNodeId={focusedNodeId}
				identity={managerNode.uuid}
				onExpand={openness.setExpanded}
				onActivate={onSelectNode}
				variableHeights={true}
				scroller={treeElement}>
				{#snippet item(row)}
					{@const rowNode = graphState?.nodesById.get(row.nodeId)}
					<div
						class="manager-virtual-row"
						data-node-context-child-creation={rowNode && !canCreateNodeChildren(rowNode)
							? 'false'
							: undefined}
						style:padding-inline-start={`${row.indent * 0.7}rem`}>
						<OutlinerItem
							nodeId={row.nodeId}
							siblingParentId={row.parentId}
							level={row.level}
							renderNodeChildren={false}
							projectedVisible={true}
							projectedExpansion={row.expanded}
							opennessByNodeId={openness.overrides}
							onNodeOpennessChange={openness.setExpanded}
							mode="tree"
							{focusedNodeId}
							{nodeFilter}
							{canRenderNodeChildren}
							rowSupplementComponent={RowSupplementComponent}
							nodeDraggable={canDragNode}
							{nodeSourceDraggable}
							activeDragNodeIds={drag.sourceIds}
							dropTarget={drag.target}
							{initiallyExpandedDepth}
							{showSessionSelection}
							{onSelectNode}
							onNodeDragStart={handleNodeDragStart}
							onNodeDragOver={drag.over}
							onNodeDrop={drag.drop} />
					</div>
				{/snippet}
			</TreeRows>
		{/if}
	</div>
</div>

<style>
	.manager-list-panel {
		display: flex;
		flex-direction: column;
		flex: 1 1 auto;
		min-block-size: 0;
		min-inline-size: 0;
		height: 100%;
	}

	.manager-list-header {
		display: flex;
		align-items: center;
		gap: 0.35rem;
		box-sizing: border-box;
	}

	.manager-list-search {
		flex: 1 1 auto;
		min-inline-size: 0;
		padding: 0.25rem;
		box-sizing: border-box;
	}

	.manager-list-add-button {
		flex: 0 0 auto;
		display: inline-flex;
		align-items: center;
	}

	.manager-list-content {
		flex: 1;
		min-block-size: 0;
		overflow: auto;
		scrollbar-gutter: stable;
		padding: 0.5rem;
		border-radius: 0.45rem;
		transition:
			background-color 0.12s ease,
			outline-color 0.12s ease;
		outline: solid 0.08rem transparent;
	}

	.manager-list-content.root-drop-active {
		background: rgb(from var(--gc-color-selection) r g b / 0.08);
		outline-color: rgb(from var(--gc-color-selection) r g b / 0.45);
	}

	.manager-virtual-row {
		inline-size: 100%;
		box-sizing: border-box;
	}

	.manager-list-empty {
		padding: 0.35rem 0.25rem;
		color: rgb(from var(--gc-color-text) r g b / 0.72);
		font-size: 0.8rem;
	}
</style>
