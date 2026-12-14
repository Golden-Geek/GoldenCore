import { describe, expect, it } from 'vitest';
import { createGraphStore } from '../../../../store/graph.svelte';
import type { UiNodeDto } from '../../../../types';
import { matrixColumns, matrixColumnWraps } from '../preset-matrix-model';

describe('Preset Matrix column wraps', () => {
	it('keeps the correct ancestor wraps when their headers scroll out of the window', () => {
		const graph = createGraphStore().state;
		for (let nodeId = 0; nodeId <= 7; nodeId++) {
			graph.nodesById.set(nodeId, {
				node_id: nodeId,
				uuid: String(nodeId),
				node_type: nodeId === 0 ? 'folder' : 'preset'
			} as UiNodeDto);
		}
		graph.childrenById.set(0, [1, 7]);
		graph.childrenById.set(1, [2, 6]);
		graph.childrenById.set(2, [3, 5]);
		graph.childrenById.set(3, [4]);
		const { columns, branchLevels } = matrixColumns(graph, graph.nodesById.get(0));
		const spans = (start: number, end: number) =>
			matrixColumnWraps(columns, start, end).map((branch) => [branch.index, branch.end]);

		expect(branchLevels).toBe(3);
		expect(columns.map((column) => column.preset.node_id)).toEqual([1, 2, 3, 4, 5, 6, 7]);
		expect(spans(3, 4)).toEqual([[0, 6], [1, 5], [2, 4]]);
		expect(spans(4, 5)).toEqual([[0, 6], [1, 5]]);
		expect(spans(5, 7)).toEqual([[0, 6]]);
		expect(spans(6, 7)).toEqual([]);
	});
});
