import type { WorkbenchSession } from '../../../store/workbench.svelte';
import { readNodeDragPayload, resolveDragNode } from '../../common/node-drag';
import { NODE_ENABLED_ASPECT, presetAncestor, PRESET_MANAGER_TYPE } from './preset-model';

export function resolvePresetDragSource(event: DragEvent, session: WorkbenchSession | null) {
	if (!session || session.status !== 'connected' || session.loading.visible) return null;
	const payload = readNodeDragPayload(event);
	const graph = session.graph.state;
	const node = resolveDragNode(graph, payload, session, true);
	if (!node || presetAncestor(graph, node, PRESET_MANAGER_TYPE)) return null;
	const aspect = payload?.kind === 'enablement' ? NODE_ENABLED_ASPECT : undefined;
	if (aspect && !node.meta.can_be_disabled) return null;
	return { node, aspect, fromInspector: payload?.source === 'inspector' };
}
