import type { WorkbenchSession } from '../../store/workbench.svelte';
import type { UiNodeDto } from '../../types';
import { readNodeDragPayload, resolveDragNode } from './node-drag';

type NodeDrop = () => Promise<unknown>;
type NodeDropHandler = (
	source: UiNodeDto,
	target: UiNodeDto,
	session: WorkbenchSession
) => NodeDrop | null;

const handlers = new Map<string, NodeDropHandler>();

/** Adds an application action for a node drop before the target's default action. */
export function registerNodeDropHandler(key: string, handler: NodeDropHandler): () => void {
	handlers.set(key, handler);
	return () => {
		if (handlers.get(key) === handler) handlers.delete(key);
	};
}

function resolveNodeDrop(
	event: DragEvent,
	target: UiNodeDto,
	session: WorkbenchSession | null
): NodeDrop | null {
	if (!handlers.size || !session || session.status !== 'connected' || session.loading.visible)
		return null;
	const graph = session.graph.state;
	const source = resolveDragNode(graph, readNodeDragPayload(event), session);
	const live = graph.nodesById.get(target.node_id);
	if (!source || live?.uuid !== target.uuid) return null;
	for (const handler of handlers.values()) {
		const drop = handler(source, live, session);
		if (drop) return drop;
	}
	return null;
}

export function previewNodeDrop(
	event: DragEvent,
	target: UiNodeDto,
	session: WorkbenchSession | null
): boolean {
	if (!resolveNodeDrop(event, target, session)) return false;
	event.preventDefault();
	event.stopPropagation();
	if (event.dataTransfer) event.dataTransfer.dropEffect = 'copy';
	return true;
}

export function completeNodeDrop(
	event: DragEvent,
	target: UiNodeDto,
	session: WorkbenchSession | null
): boolean {
	if (!session) return false;
	const drop = resolveNodeDrop(event, target, session);
	if (!drop) return false;
	event.preventDefault();
	event.stopPropagation();
	const generation = session.snapshotGeneration;
	void drop().catch((error: unknown) => {
		if (session.snapshotGeneration === generation)
			session.appendUiLogRecord('error', 'node drop', String(error));
	});
	return true;
}
