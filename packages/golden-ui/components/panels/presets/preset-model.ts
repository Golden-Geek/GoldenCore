import type { UiPresetTarget } from '../../../generated/rust_protocol/UiPresetTarget';
import type { GraphState } from '../../../store/graph.svelte';
import type { UiNodeDto } from '../../../types';

export const PRESET_MANAGER_PANEL = 'presetManager';
export const PRESET_MATRIX_PANEL = 'presetMatrix';
export const PRESET_MANAGER_TYPE = 'preset_manager';
export const PRESET_GROUP_TYPE = 'preset_group';
export const PRESET_MEMBER_TYPE = 'preset_member';
export const PRESET_TYPE = 'preset';
export const NODE_ENABLED_ASPECT = 'node-enabled';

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

export type PresetMemberTreeRow = { node: UiNodeDto; depth: number };

export function presetMemberRows(graph: GraphState | null, root: UiNodeDto | null | undefined) {
	const pending = presetChildren(graph, root)
		.reverse()
		.map((node) => ({ node, depth: 0 }));
	const rows: PresetMemberTreeRow[] = [];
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

export function visiblePresetMemberRows(rows: PresetMemberTreeRow[], collapsed: ReadonlySet<string>) {
	if (!collapsed.size) return rows;
	let closedDepth = Infinity;
	return rows.filter(({ node, depth }) => {
		if (depth > closedDepth) return false;
		closedDepth = collapsed.has(node.uuid) ? depth : Infinity;
		return true;
	});
}

const declarations = new WeakMap<readonly number[], ReadonlyMap<string, number>>();

function childDeclaration(
	graph: GraphState | null,
	parent: UiNodeDto | null | undefined,
	id: string
) {
	if (!parent || !graph) return;
	let index = declarations.get(parent.children);
	if (!index) {
		const next = new Map<string, number>();
		for (const nodeId of parent.children) {
			const child = graph.nodesById.get(nodeId);
			if (child) next.set(child.decl_id, nodeId);
		}
		index = next;
		declarations.set(parent.children, next);
	}
	const nodeId = index.get(id);
	return nodeId === undefined ? undefined : graph.nodesById.get(nodeId);
}

export function presetMemberContainer(
	graph: GraphState | null,
	preset: UiNodeDto | null | undefined
) {
	return childDeclaration(graph, preset, 'member_overrides');
}

export function presetMemberState(
	graph: GraphState | null,
	preset: UiNodeDto | null | undefined,
	member: string
) {
	const container = presetMemberContainer(graph, preset);
	const direct = childDeclaration(graph, container, 'member_' + member.replaceAll('-', ''));
	if (direct) return direct;
	const rows = presetChildren(graph, container);
	return rows.find((row) => {
		const reference = presetChildren(graph, row).find((child) => child.decl_id === 'member');
		const value = reference?.data.kind === 'parameter' ? reference.data.param.value : null;
		return value?.kind === 'reference' && value.uuid === member;
	});
}

export function presetValueControl(
	graph: GraphState | null,
	preset: UiNodeDto | null | undefined,
	member: string,
	target: UiPresetTarget
) {
	const prefix = target.aspect === NODE_ENABLED_ASPECT ? 'state_enabled_' : 'state_';
	if (target.aspect && target.aspect !== NODE_ENABLED_ASPECT) return undefined;
	const row = presetMemberState(graph, preset, member);
	return childDeclaration(graph, row, prefix + target.node.replaceAll('-', ''));
}

export function presetMemberSetting(
	graph: GraphState | null,
	preset: UiNodeDto | null | undefined,
	member: UiNodeDto,
	declaration: string,
	container?: string
) {
	const lookup = (parent: UiNodeDto | undefined) =>
		childDeclaration(
			graph,
			container ? childDeclaration(graph, parent, container) : parent,
			declaration
		);
	for (let current = preset; current?.node_type === PRESET_TYPE;) {
		const setting = lookup(presetMemberState(graph, current, member.uuid));
		if (
			setting &&
			!(
				declaration === 'recall_mode' &&
				setting.data.kind === 'parameter' &&
				setting.data.param.value.kind === 'enum' &&
				setting.data.param.value.value === 'automatic'
			)
		)
			return { node: setting, inherited: current.uuid !== preset?.uuid };
		const parent = graph?.parentById.get(current.node_id);
		current = parent === undefined ? null : graph?.nodesById.get(parent);
	}
	const setting = lookup(member);
	return setting ? { node: setting, inherited: !!preset } : null;
}

/** Aggregate providers choose timing for their destinations. Ordinary parameters have a fixed value kind. */
export function presetMemberInterpolates(graph: GraphState | null, member: UiNodeDto) {
	const reference = childDeclaration(graph, member, 'source');
	const source = reference?.data.kind === 'parameter' ? reference.data.param.value : null;
	const target = source?.kind === 'reference' ? graph?.nodesById.getByUuid(source.uuid) : undefined;
	return (
		target?.data.kind !== 'parameter' ||
		['int', 'float', 'vec2', 'vec3', 'color', 'css_value'].includes(target.data.param.value.kind)
	);
}

/** Finds the membership for an ordinary Load Mode parameter in either part of the preset tree. */
export function presetModeOwner(graph: GraphState | null, node: UiNodeDto) {
	if (!graph || node.decl_id !== 'recall_mode') return null;
	const parentId = graph.parentById.get(node.node_id);
	if (parentId === undefined) return null;
	const parent = graph.nodesById.get(parentId);
	if (!parent) return null;
	if (isPresetMember(parent)) return { member: parent, inherit: false };
	const collectionId = graph.parentById.get(parentId);
	if (
		collectionId === undefined ||
		graph.nodesById.get(collectionId)?.decl_id !== 'member_overrides'
	)
		return null;
	const membership = childDeclaration(graph, parent, 'member');
	const value = membership?.data.kind === 'parameter' ? membership.data.param.value : null;
	const member = value?.kind === 'reference' ? graph.nodesById.getByUuid(value.uuid) : undefined;
	return member && isPresetMember(member) ? { member, inherit: true } : null;
}
