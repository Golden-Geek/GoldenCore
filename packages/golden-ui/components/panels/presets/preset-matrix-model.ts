import type { UiPresetMatrixRow } from '../../../generated/rust_protocol/UiPresetMatrixRow';
import type { UiPresetSlotChoice } from '../../../generated/rust_protocol/UiPresetSlotChoice';
import type { GraphState } from '../../../store/graph.svelte';
import type { UiNodeDto } from '../../../types';
import { isPresetNode, presetChildren, type PresetMemberTreeRow } from './preset-model';

export const matrixRowHeight = 32;
export const matrixColumnWidth = 192;
export const matrixColumnGap = 12;
export const matrixMemberWidth = 132;
export const matrixLiveValueWidth = 184;
export const matrixSlotPageSize = 100;
export const matrixRowLimit = 48;
export const matrixColumnLimit = 12;

export type MatrixExpansion = {
	preset: string;
	total: number;
	slots: ReadonlyMap<number, UiPresetSlotChoice>;
};
export type MatrixRowBlock = PresetMemberTreeRow & { start: number; expansion?: MatrixExpansion };
export type MatrixFolderSpan = PresetMemberTreeRow & { start: number; end: number };
export type MatrixMemberRow = {
	index: number;
	member: UiNodeDto;
	depth: number;
	slotIndex: number | null;
	slot?: UiPresetSlotChoice;
};
export type MatrixRow = MatrixMemberRow | { index: number; folder: UiNodeDto; depth: number };

export type MatrixColumn = {
	preset: UiNodeDto;
	index: number;
	end: number;
	depth: number;
	parentIndex?: number;
};

export function matrixColumns(graph: GraphState | null, folder: UiNodeDto | undefined) {
	const pending = presetChildren(graph, folder)
		.filter(isPresetNode)
		.reverse()
		.map((preset) => ({ preset, depth: 0 }));
	const columns: MatrixColumn[] = [];
	const ancestors: number[] = [];
	let branchLevels = 0;
	while (pending.length) {
		const { preset, depth } = pending.pop()!;
		const index = columns.length;
		while (ancestors.length > depth) columns[ancestors.pop()!].end = index;
		columns.push({ preset, index, end: index + 1, depth, parentIndex: ancestors.at(-1) });
		ancestors.push(index);

		const children = presetChildren(graph, preset).filter(isPresetNode);
		if (children.length) branchLevels = Math.max(branchLevels, depth + 1);
		for (let child = children.length - 1; child >= 0; child--)
			pending.push({ preset: children[child], depth: depth + 1 });
	}
	for (const index of ancestors) columns[index].end = columns.length;
	return { columns, branchLevels };
}

/** Include ancestor wraps that start outside the mounted column window. */
export function matrixColumnWraps(columns: MatrixColumn[], start: number, end: number) {
	if (end <= start) return [];
	const wraps: MatrixColumn[] = [];
	let parent = columns[start]?.parentIndex;
	while (parent !== undefined) {
		const ancestor = columns[parent];
		wraps.push(ancestor);
		parent = ancestor.parentIndex;
	}
	wraps.reverse();
	for (let index = start; index < end; index++) {
		const column = columns[index];
		if (column.end > index + 1) wraps.push(column);
	}
	return wraps;
}

export function matrixRows(rows: PresetMemberTreeRow[], expanded: ReadonlyMap<string, MatrixExpansion>) {
	let total = 0;
	const folders = new Map<number, MatrixFolderSpan>();
	const ancestors: MatrixFolderSpan[] = [];
	const blocks = rows.map((row): MatrixRowBlock => {
		const expansion = expanded.get(row.node.uuid);
		const start = total;
		total += 1 + (expansion?.total ?? 0);
		while (ancestors.length && ancestors[ancestors.length - 1].depth >= row.depth) {
			ancestors.pop()!.end = start;
		}
		if (row.node.node_type === 'folder') {
			const folder = { ...row, start, end: total };
			folders.set(row.node.node_id, folder);
			ancestors.push(folder);
		}
		return { ...row, start, expansion };
	});
	for (const folder of ancestors) folder.end = total;
	return { blocks, folders, total };
}

export function matrixRowAt(blocks: MatrixRowBlock[], index: number): MatrixRow | undefined {
	if (index < 0 || !blocks.length) return undefined;
	let low = 0;
	let high = blocks.length;
	while (low + 1 < high) {
		const middle = Math.floor((low + high) / 2);
		if (blocks[middle].start > index) high = middle;
		else low = middle;
	}
	const { node, depth, start, expansion } = blocks[low];
	if (index === start) {
		if (node.node_type === 'folder') return { index, folder: node, depth };
		return { index, member: node, depth, slotIndex: null };
	}
	const slotIndex = index - start - 1;
	if (!expansion || slotIndex >= expansion.total) return undefined;
	return { index, member: node, depth, slotIndex, slot: expansion.slots.get(slotIndex) };
}

export function matrixRowKey(row: MatrixRow) {
	if ('folder' in row) return row.folder.uuid;
	return JSON.stringify([
		row.member.uuid,
		row.slotIndex,
		row.slot?.target.node,
		row.slot?.target.aspect
	]);
}

/** Keep offsets sparse because an expanded member can report slots that have not been loaded. */
export function matrixRowGeometry(total: number, heights: ReadonlyMap<number, number>) {
	let extra = 0;
	const adjustments = [...heights].sort(([a], [b]) => a - b).map(([row, height]) => {
		extra += height - matrixRowHeight;
		return { row, extra };
	});

	function offset(row: number) {
		let low = 0;
		let high = adjustments.length;
		while (low < high) {
			const middle = Math.floor((low + high) / 2);
			if (adjustments[middle].row < row) low = middle + 1;
			else high = middle;
		}
		return row * matrixRowHeight + (adjustments[low - 1]?.extra ?? 0);
	}

	function rowAt(position: number) {
		if (!adjustments.length) return Math.min(total, Math.max(0, Math.floor(position / matrixRowHeight)));
		let low = 0;
		let high = total;
		while (low < high) {
			const middle = Math.floor((low + high) / 2);
			if (offset(middle + 1) <= position) low = middle + 1;
			else high = middle;
		}
		return low;
	}

	return {
		offset,
		rowAt,
		height: (row: number) => heights.get(row) ?? matrixRowHeight,
		totalHeight: offset(total)
	};
}

/** Reveal a folder's descendants from the top without changing the height of their controls. */
export function matrixFolderReveal(
	geometry: ReturnType<typeof matrixRowGeometry>,
	folder: MatrixFolderSpan,
	progress: number
) {
	const start = geometry.offset(folder.start + 1);
	const end = geometry.offset(folder.end);
	const clip = start + (end - start) * progress;
	const last = geometry.rowAt(clip);
	const firstHidden = geometry.offset(last) < clip ? last + 1 : last;

	return {
		...geometry,
		firstHidden,
		endHidden: folder.end,
		totalHeight: clip + (geometry.totalHeight - end),
		offset: (row: number) => row >= folder.end
			? clip + (geometry.offset(row) - end)
			: Math.min(geometry.offset(row), clip),
		rowAt: (position: number) => geometry.rowAt(position >= clip ? end + (position - clip) : position)
	};
}

export function matrixQueryRow(row: MatrixRow): UiPresetMatrixRow | undefined {
	if ('folder' in row || (row.slotIndex !== null && !row.slot)) return undefined;
	return { member: row.member.uuid, target: row.slot?.target ?? null };
}

export function matrixCellKey(preset: string, row: UiPresetMatrixRow) {
	return JSON.stringify([preset, row.member, row.target?.node ?? null, row.target?.aspect ?? null]);
}

export function axisStart(offset: number, size: number, total: number) {
	return Math.min(total, Math.max(0, Math.floor(offset / size) - 2));
}

export function axisEnd(offset: number, viewport: number, size: number, total: number) {
	return Math.min(total, Math.max(0, Math.ceil((offset + viewport) / size) + 2));
}

export function matrixBatches<T>(items: T[], size: number) {
	const batches: T[][] = [];
	for (let start = 0; start < items.length; start += size) {
		batches.push(items.slice(start, start + size));
	}
	return batches;
}
