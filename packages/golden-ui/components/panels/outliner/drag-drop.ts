import type { GraphState } from '../../../store/graph.svelte';
import type { NodeId, UiNodeDto } from '../../../types';
import type { OutlinerRow } from './visible-rows';

export type OutlinerDropZone = 'before' | 'inside' | 'after';

export interface OutlinerDropTarget {
	hoverNodeId: NodeId;
	zone: OutlinerDropZone;
	newParentId: NodeId;
	newPrevSiblingId: NodeId | null;
}

const getNode = (graphState: GraphState | null, nodeId: NodeId): UiNodeDto | null =>
	graphState?.nodesById.get(nodeId) ?? null;

const hasAncestorIn = (
	graphState: GraphState,
	nodeId: NodeId,
	ancestors: ReadonlySet<NodeId>
): boolean => {
	let current = graphState.parentById.get(nodeId);
	while (current !== undefined) {
		if (ancestors.has(current)) {
			return true;
		}
		current = graphState.parentById.get(current);
	}
	return false;
};

const currentParentIdForNode = (graphState: GraphState | null, nodeId: NodeId): NodeId | null => {
	const parentId = graphState?.parentById.get(nodeId);
	return parentId === undefined ? null : parentId;
};

interface MovedItemRootDescriptor {
	nodeId: NodeId;
	nodeType: string;
	itemKind: string;
}

interface MovedSubtreeDescriptor {
	nodeIds: Set<NodeId>;
	itemRoots: MovedItemRootDescriptor[];
}

const collectMovedSubtree = (
	graphState: GraphState | null,
	rootNodeId: NodeId
): MovedSubtreeDescriptor => {
	const rootNode = getNode(graphState, rootNodeId);
	if (!graphState || !rootNode) {
		return {
			nodeIds: new Set<NodeId>(),
			itemRoots: []
		};
	}

	const nodeIds = new Set<NodeId>();
	const movedItemRoots: MovedItemRootDescriptor[] = [];
	const pendingNodeIds: NodeId[] = [rootNodeId];
	while (pendingNodeIds.length > 0) {
		const nodeId = pendingNodeIds.pop();
		if (nodeId === undefined) {
			continue;
		}
		const node = getNode(graphState, nodeId);
		if (!node) {
			continue;
		}
		nodeIds.add(nodeId);
		if (node.user_role === 'itemRoot') {
			movedItemRoots.push({
				nodeId,
				nodeType: node.node_type,
				itemKind: node.user_item_kind.trim()
			});
		}
		for (const childId of node.children) {
			pendingNodeIds.push(childId);
		}
	}

	return {
		nodeIds,
		itemRoots: movedItemRoots
	};
};

const isContainerNode = (node: UiNodeDto | null): node is UiNodeDto => {
	if (!node) {
		return false;
	}
	return node.accepted_user_item_kinds.length > 0 || node.creatable_user_items.length > 0;
};

const nearestContainerAncestor = (
	graphState: GraphState | null,
	startNodeId: NodeId
): NodeId | null => {
	let current: NodeId | undefined = startNodeId;
	while (current !== undefined) {
		const node = getNode(graphState, current);
		if (!node) {
			return null;
		}
		if (isContainerNode(node)) {
			return current;
		}
		current = graphState?.parentById.get(current);
	}
	return null;
};

const nearestContainerAncestorOfParent = (
	graphState: GraphState | null,
	nodeId: NodeId
): NodeId | null => {
	const parentId = currentParentIdForNode(graphState, nodeId);
	return parentId === null ? null : nearestContainerAncestor(graphState, parentId);
};

const containerAcceptsMovedRoot = (
	container: UiNodeDto,
	movedRoot: MovedItemRootDescriptor
): boolean => {
	if (
		container.accepted_user_item_kinds.some(
			(acceptedKind) => acceptedKind === '*' || acceptedKind === movedRoot.itemKind
		)
	) {
		return true;
	}

	return container.creatable_user_items.some(
		(candidate) =>
			candidate.node_type === movedRoot.nodeType || candidate.item_kind === movedRoot.itemKind
	);
};

const parentAcceptsMovedNode = (
	graphState: GraphState | null,
	sourceNodeId: NodeId,
	newParentId: NodeId
): boolean => {
	const movedSubtree = collectMovedSubtree(graphState, sourceNodeId);
	if (movedSubtree.itemRoots.length === 0) {
		return false;
	}

	const targetContainer = getNode(graphState, newParentId);
	if (!isContainerNode(targetContainer)) {
		return false;
	}

	return movedSubtree.itemRoots.every((movedRoot) => {
		const oldContainerId = nearestContainerAncestorOfParent(graphState, movedRoot.nodeId);
		const containerChanges = oldContainerId === null || !movedSubtree.nodeIds.has(oldContainerId);
		if (!containerChanges) {
			return true;
		}

		return containerAcceptsMovedRoot(targetContainer, movedRoot);
	});
};

export const canDragOutlinerNode = (
	graphState: GraphState | null,
	node: UiNodeDto | null
): boolean => {
	if (!graphState || !node) {
		return false;
	}
	if (graphState.rootId === node.node_id) {
		return false;
	}
	return node.user_role === 'itemRoot' && node.meta.user_permissions.can_remove_and_duplicate;
};

/** Scope the shared selection to this tree's projection, including unmounted rows. */
export function collectOutlinerDragRoots(
	graph: GraphState,
	rows: readonly OutlinerRow[],
	selectedNodeIds: readonly NodeId[],
	grabbedNode: UiNodeDto,
	canDrag: (node: UiNodeDto) => boolean
): NodeId[] {
	const selected = new Set(selectedNodeIds);
	if (!selected.has(grabbedNode.node_id)) return [grabbedNode.node_id];
	const local: NodeId[] = [];
	for (const { nodeId } of rows) {
		if (!selected.has(nodeId)) continue;
		const node = graph.nodesById.get(nodeId);
		if (node && canDragOutlinerNode(graph, node) && canDrag(node)) local.push(nodeId);
	}
	const dragged = new Set(local);
	return local.filter((id) => !hasAncestorIn(graph, id, dragged));
}

export const resolveOutlinerGroupDropTarget = (
	graphState: GraphState | null,
	sourceNodeIds: readonly NodeId[],
	hoverNodeId: NodeId,
	zone: OutlinerDropZone,
	canDrag: (node: UiNodeDto) => boolean
): OutlinerDropTarget | null => {
	if (!graphState || !sourceNodeIds.length || !getNode(graphState, hoverNodeId)) return null;
	const dragged = new Set(sourceNodeIds);
	if (dragged.has(hoverNodeId) || hasAncestorIn(graphState, hoverNodeId, dragged)) return null;
	const effectiveZone =
		graphState.rootId !== null && hoverNodeId === graphState.rootId ? 'inside' : zone;
	const newParentId =
		effectiveZone === 'inside' ? hoverNodeId : currentParentIdForNode(graphState, hoverNodeId);
	if (newParentId === null) return null;
	for (const id of sourceNodeIds) {
		const node = getNode(graphState, id);
		if (
			!node ||
			!canDragOutlinerNode(graphState, node) ||
			!canDrag(node) ||
			hasAncestorIn(graphState, id, dragged) ||
			!parentAcceptsMovedNode(graphState, id, newParentId)
		)
			return null;
	}

	const children = getNode(graphState, newParentId)?.children ?? [];
	const stationary = children.filter((id) => !dragged.has(id));
	const hoverIndex = stationary.indexOf(hoverNodeId);
	if (effectiveZone !== 'inside' && hoverIndex < 0) return null;
	const insertionIndex =
		effectiveZone === 'inside' ? stationary.length : hoverIndex + Number(effectiveZone === 'after');
	const newPrevSiblingId = stationary[insertionIndex - 1] ?? null;
	const originalIndex = newPrevSiblingId === null ? 0 : children.indexOf(newPrevSiblingId) + 1;
	if (sourceNodeIds.every((id, index) => children[originalIndex + index] === id)) return null;

	return {
		hoverNodeId,
		zone: effectiveZone,
		newParentId,
		newPrevSiblingId
	};
};

export const resolveOutlinerDropTarget = (
	graphState: GraphState | null,
	sourceNodeId: NodeId,
	hoverNodeId: NodeId,
	zone: OutlinerDropZone
): OutlinerDropTarget | null =>
	resolveOutlinerGroupDropTarget(graphState, [sourceNodeId], hoverNodeId, zone, () => true);

export function outlinerRowDropZone(event: DragEvent): OutlinerDropZone {
	if (!(event.currentTarget instanceof HTMLElement)) return 'inside';
	const bounds = event.currentTarget.getBoundingClientRect();
	const offset = event.clientY - bounds.top;
	if (offset <= bounds.height * 0.3) return 'before';
	if (offset >= bounds.height * 0.7) return 'after';
	return 'inside';
}
