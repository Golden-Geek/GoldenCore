import type { WorkbenchSession } from '../../../store/workbench.svelte';
import { readNodeDragPayload, resolveDragNode } from '../../common/node-drag';
import { presetAncestor, PRESET_MANAGER_TYPE } from './preset-model';

export function resolvePresetDragSource(event: DragEvent, session: WorkbenchSession | null) {
	if (!session || session.status !== 'connected' || session.loading.visible) return null;
	const payload = readNodeDragPayload(event);
	const graph = session.graph.state;
	const node = resolveDragNode(graph, payload, session);
	if (!node || presetAncestor(graph, node, PRESET_MANAGER_TYPE)) return null;
	return { node, fromInspector: payload?.source === 'inspector' };
}
