import type { GraphState } from '../../../store/graph.svelte';
import type { UiNodeDto } from '../../../types';

export const PRESET_MANAGER_PANEL = 'presetManager';
export const PRESET_MATRIX_PANEL = 'presetMatrix';
export const PRESET_MANAGER_TYPE = 'preset_manager';
export const PRESET_GROUP_TYPE = 'preset_group';
export const PRESET_MEMBER_TYPE = 'preset_member';
export const PRESET_TYPE = 'preset';

export function presetChildren(
	graph: GraphState | null,
	parent: UiNodeDto | null | undefined
): UiNodeDto[] {
	if (!graph || !parent) return [];
	return (graph.childrenById.get(parent.node_id) ?? []).flatMap((id) => {
		const node = graph.nodesById.get(id);
		return node ? [node] : [];
	});
}

export function presetManagerNode(graph: GraphState | null): UiNodeDto | null {
	const root = graph?.rootId != null ? graph.nodesById.get(graph.rootId) : null;
	return presetChildren(graph, root).find((node) => node.node_type === PRESET_MANAGER_TYPE) ?? null;
}

export function presetAncestor(
	graph: GraphState | null,
	node: UiNodeDto | null | undefined,
	type: string
): UiNodeDto | null {
	if (!graph) return null;
	let current = node;
	while (current) {
		if (current.node_type === type) return current;
		const parent = graph.parentById.get(current.node_id);
		current = parent === undefined ? null : graph.nodesById.get(parent);
	}
	return null;
}

export function isPresetNode(node: UiNodeDto | null): node is UiNodeDto {
	return node?.node_type === PRESET_TYPE;
}

export function isPresetMember(node: UiNodeDto | null): node is UiNodeDto {
	return node?.node_type === PRESET_MEMBER_TYPE;
}

export function presetMemberRows(graph: GraphState | null, root: UiNodeDto | null | undefined) {
	const pending = presetChildren(graph, root)
		.reverse()
		.map((node) => ({ node, depth: 0 }));
	const rows: { node: UiNodeDto; depth: number }[] = [];
	while (pending.length) {
		const row = pending.pop()!;
		if (row.node.node_type === PRESET_MEMBER_TYPE) rows.push(row);
		else if (row.node.node_type === 'folder') {
			rows.push(row);
			for (const node of presetChildren(graph, row.node).reverse())
				pending.push({ node, depth: row.depth + 1 });
		}
	}
	return rows;
}
