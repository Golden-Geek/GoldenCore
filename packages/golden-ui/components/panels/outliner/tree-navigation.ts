type RowId = number | string;

interface TreeRow<Id extends RowId> {
	nodeId: Id;
	indent: number;
	expanded?: boolean;
}

export interface TreePosition<Id extends RowId> {
	row: TreeRow<Id>;
	index: number;
	parentId: Id | null;
	position: number;
	siblings: number;
}

/** Index the visible projection once, including hoisted rows and filtered sibling groups. */
export function indexTreeRows<Id extends RowId>(
	rows: readonly TreeRow<Id>[]
): ReadonlyMap<Id, TreePosition<Id>> {
	const positions = new Map<Id, TreePosition<Id>>();
	const ancestors: TreeRow<Id>[] = [];
	const groups = new Map<Id | null, TreePosition<Id>[]>();
	rows.forEach((row, index) => {
		while (ancestors.length && ancestors.at(-1)!.indent >= row.indent) ancestors.pop();
		const parentId = ancestors.at(-1)?.nodeId ?? null;
		const group = groups.get(parentId) ?? [];
		const entry = { row, index, parentId, position: group.length + 1, siblings: 0 };
		group.push(entry);
		groups.set(parentId, group);
		positions.set(row.nodeId, entry);
		ancestors.push(row);
	});
	for (const group of groups.values()) for (const entry of group) entry.siblings = group.length;
	return positions;
}

export type TreeNavigationIntent<Id extends RowId> =
	| { kind: 'focus'; nodeId: Id }
	| { kind: 'expand'; nodeId: Id; expanded: boolean }
	| { kind: 'activate'; nodeId: Id };

/** Navigation touches the indexed projection, never the full graph or mounted DOM subset. */
export function treeNavigationIntent<Id extends RowId>(
	rows: readonly TreeRow<Id>[],
	positions: ReadonlyMap<Id, TreePosition<Id>>,
	nodeId: Id | null,
	key: string
): TreeNavigationIntent<Id> | null {
	const entry = nodeId === null ? undefined : positions.get(nodeId);
	if (!entry) return rows.length ? { kind: 'focus', nodeId: rows[0].nodeId } : null;
	const { row, index, parentId } = entry;
	const focus = (index: number): TreeNavigationIntent<Id> => ({
		kind: 'focus',
		nodeId: rows[Math.max(0, Math.min(index, rows.length - 1))].nodeId
	});
	switch (key) {
		case 'ArrowDown':
			return focus(index + 1);
		case 'ArrowUp':
			return focus(index - 1);
		case 'Home':
			return focus(0);
		case 'End':
			return focus(rows.length - 1);
		case 'ArrowRight':
			if (row.expanded === false) return { kind: 'expand', nodeId: row.nodeId, expanded: true };
			return rows[index + 1]?.indent > row.indent ? focus(index + 1) : null;
		case 'ArrowLeft':
			if (row.expanded === true) return { kind: 'expand', nodeId: row.nodeId, expanded: false };
			return parentId === null ? null : { kind: 'focus', nodeId: parentId };
		case 'Enter':
		case ' ':
			return { kind: 'activate', nodeId: row.nodeId };
		default:
			return null;
	}
}
