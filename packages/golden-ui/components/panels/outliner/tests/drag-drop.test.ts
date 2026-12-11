import { describe, expect, it } from 'vitest';
import type { GraphState } from '../../../../store/graph.svelte';
import { VersionedNodeMap } from '../../../../store/graph-index';
import { IdentifiedNodeMap } from '../../../../store/graph-node-index';
import type { UiNodeDto } from '../../../../types';
import { collectOutlinerDragRoots, resolveOutlinerGroupDropTarget } from '../drag-drop';

const node = (node_id: number, children: number[] = [], accepts: string[] = []) =>
	({
		node_id,
		uuid: String(node_id),
		meta: { user_permissions: { can_remove_and_duplicate: true } },
		user_role: 'itemRoot',
		user_item_kind: node_id === 8 ? 'other' : 'media',
		accepted_user_item_kinds: accepts,
		creatable_user_items: [],
		children
	}) as UiNodeDto;

const nodes = [
	node(1, [2, 8], ['*']),
	node(2, [3, 5, 6, 7], ['media']),
	node(3, [4], ['media']),
	node(4),
	node(5),
	node(6),
	node(7, [], ['media']),
	node(8)
];
const graph: GraphState = {
	rootId: 1,
	nodesById: new IdentifiedNodeMap(nodes.map((node) => [node.node_id, node])),
	parentById: new VersionedNodeMap(
		nodes.flatMap((node) => node.children.map((child) => [child, node.node_id] as const))
	),
	childrenById: new VersionedNodeMap(),
	structuralChildrenById: new VersionedNodeMap(),
	paramsById: new VersionedNodeMap(),
	addressRevision: 0,
	requiresResync: false
};
const rows = [3, 4, 5, 6, 7].map((nodeId) => ({ nodeId, parentId: 2, level: 0, indent: 0 }));
const grab = (id: number, selected: number[], canDrag = (_node: UiNodeDto) => true) =>
	collectOutlinerDragRoots(graph, rows, selected, graph.nodesById.get(id)!, canDrag);
const target = (ids: number[], hover: number, zone: 'before' | 'inside' | 'after') =>
	resolveOutlinerGroupDropTarget(graph, ids, hover, zone, () => true);

describe('outliner group moves', () => {
	it('scopes selection to projected rows in tree order and moves selected descendants only with their parent', () => {
		expect(grab(4, [8, 6, 4, 3])).toEqual([3, 6]);
		expect(grab(6, [8, 6, 5], (node) => node.node_id !== 5)).toEqual([6]);
		expect(grab(5, [3, 6])).toEqual([5]);
	});

	it('finds the insertion anchor after removing the whole dragged block', () => {
		expect(target([3, 6], 5, 'before')).toEqual({
			hoverNodeId: 5,
			zone: 'before',
			newParentId: 2,
			newPrevSiblingId: null
		});
		expect(target([3, 6], 5, 'after')?.newPrevSiblingId).toBe(5);
		expect(target([3, 6], 2, 'inside')?.newPrevSiblingId).toBe(7);
		expect(target([3, 6], 7, 'inside')?.newParentId).toBe(7);
		expect(target([3, 5], 6, 'before')).toBeNull();
	});

	it('rejects drops on a moved subtree or a destination that cannot accept the entire selection', () => {
		expect(target([3, 5], 4, 'after')).toBeNull();
		expect(target([3, 5], 3, 'inside')).toBeNull();
		expect(target([6, 8], 7, 'inside')).toBeNull();
	});
});
