import { sendMoveNodesIntent } from '../../../store/ui-intents';
import type { WorkbenchSession } from '../../../store/workbench.svelte';
import type { NodeId, UiNodeDto } from '../../../types';
import {
	canDragOutlinerNode,
	collectOutlinerDragRoots,
	outlinerRowDropZone,
	resolveOutlinerGroupDropTarget,
	type OutlinerDropTarget,
	type OutlinerDropZone
} from './drag-drop';
import type { OutlinerRow } from './visible-rows';

/** One structural drag per tree. Node reference drops still use the grabbed row's payload. */
export function createOutlinerHierarchyDrag(options: {
	session: () => WorkbenchSession | null;
	root: () => NodeId | null;
	rows?: () => readonly OutlinerRow[];
	canDrag: (node: UiNodeDto) => boolean;
	usesSessionSelection?: () => boolean;
}) {
	let source = $state.raw<{
		session: WorkbenchSession;
		generation: number;
		root: NodeId;
		ids: NodeId[];
	} | null>(null);
	let target = $state<OutlinerDropTarget | null>(null);
	let moving = false;
	const noSources = new Set<NodeId>();
	let active = $derived(
		source &&
			options.session() === source.session &&
			options.root() === source.root &&
			source.generation === source.session.snapshotGeneration
			? source
			: null
	);
	let sourceIds = $derived(active ? new Set(active.ids) : noSources);

	function end() {
		source = null;
		target = null;
	}

	function start(node: UiNodeDto) {
		end();
		const session = options.session();
		const root = options.root();
		if (!session || root === null || moving || !options.canDrag(node)) return;
		const graph = session.graph.state;
		if (!canDragOutlinerNode(graph, node)) return;
		const ids = options.rows && options.usesSessionSelection?.() !== false
			? collectOutlinerDragRoots(graph, options.rows(), session.selectedNodesIds, node, options.canDrag)
			: [node.node_id];
		source = { session, generation: session.snapshotGeneration, root, ids };
	}

	function resolve(node: UiNodeDto, zone: OutlinerDropZone) {
		return active && !moving
			? resolveOutlinerGroupDropTarget(
					active.session.graph.state,
					active.ids,
					node.node_id,
					zone,
					options.canDrag
				)
			: null;
	}

	function over(node: UiNodeDto, event: DragEvent, zone = outlinerRowDropZone(event)) {
		target = resolve(node, zone);
		if (target) {
			event.preventDefault();
			if (event.dataTransfer) event.dataTransfer.dropEffect = 'move';
		}
	}

	async function drop(node: UiNodeDto, event: DragEvent, zone = outlinerRowDropZone(event)) {
		const dragged = active;
		const destination = resolve(node, zone);
		end();
		if (!dragged || !destination) return;
		event.preventDefault();
		event.stopPropagation();
		moving = true;
		try {
			await sendMoveNodesIntent(
				dragged.ids,
				destination.newParentId,
				destination.newPrevSiblingId ?? undefined,
				dragged.session
			);
		} finally {
			moving = false;
		}
	}

	return {
		start,
		over,
		drop,
		end,
		clearTarget: () => (target = null),
		get sourceIds(): ReadonlySet<NodeId> {
			return sourceIds;
		},
		get target() {
			return active ? target : null;
		}
	};
}
