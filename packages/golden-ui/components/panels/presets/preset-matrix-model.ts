import type { UiPresetMatrixRow } from '../../../generated/rust_protocol/UiPresetMatrixRow';
import type { UiPresetSlotChoice } from '../../../generated/rust_protocol/UiPresetSlotChoice';
import type { GraphState } from '../../../store/graph.svelte';
import type { UiNodeDto } from '../../../types';
import { isPresetNode, presetChildren } from './preset-model';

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
export type MatrixRowBlock = { member: UiNodeDto; start: number; expansion?: MatrixExpansion };
export type MatrixRow = {
	index: number;
	member: UiNodeDto;
	slotIndex: number | null;
	slot?: UiPresetSlotChoice;
};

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

export function matrixRows(members: UiNodeDto[], expanded: ReadonlyMap<string, MatrixExpansion>) {
	let total = 0;
	const blocks = members.map((member): MatrixRowBlock => {
		const expansion = expanded.get(member.uuid);
		const start = total;
		total += 1 + (expansion?.total ?? 0);
		return { member, start, expansion };
	});
	return { blocks, total };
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
	const { member, start, expansion } = blocks[low];
	if (index === start) return { index, member, slotIndex: null };
	const slotIndex = index - start - 1;
	if (!expansion || slotIndex >= expansion.total) return undefined;
	return { index, member, slotIndex, slot: expansion.slots.get(slotIndex) };
}

export function matrixQueryRow(row: MatrixRow): UiPresetMatrixRow | undefined {
	if (row.slotIndex !== null && !row.slot) return undefined;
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
