import type { UiNodeDto } from '../../../../types';
import type { CurveSelection } from '../../../common/curve/types';
import {
	createInspectorEditorSelection,
	type InspectorEditorSelectionHost
} from '../editor-selection.svelte';
import { createInspectorSelectionOwner } from '../selection-owner';
import {
	createCurveSelectionProjection,
	curveSelectionNodes,
	curveSelectionSignature
} from './curve-selection';

export function createCurveInspectorSelection(context: {
	readonly session: InspectorEditorSelectionHost | null;
	readonly owner: UiNodeDto;
	readonly publishToWorkbench?: boolean;
	read(): CurveSelection;
	write(selection: CurveSelection): void;
}) {
	const projection = createCurveSelectionProjection();
	const selectionOwner = createInspectorSelectionOwner(
		(node) => node.node_type === 'animation_curve'
	);
	return createInspectorEditorSelection({
		get session() {
			return context.session;
		},
		get owner() {
			return context.owner;
		},
		get publishToWorkbench() {
			return context.publishToWorkbench;
		},
		read: context.read,
		write: context.write,
		empty: () => ({ key: null, keys: [], segments: [] }),
		signature: curveSelectionSignature,
		project: (graph, ids, owner) => projection.read(graph, ids, owner.node_id, owner.uuid),
		resolve: (graph, owner, selected) => {
			if (selected.keys.length === 0 && selected.segments.length === 0) {
				// An empty canvas gesture can dismiss curve sub-selection, but must not take over a parent Inspector.
				const ids = context.session?.selectedNodesIds ?? [];
				if (!ids.some((id) => id !== owner) || selectionOwner.read(graph, ids) !== owner)
					return null;
			}
			return curveSelectionNodes(graph, owner, selected);
		},
		retainPrimary: (selected, current) => ({
			...selected,
			key: current.key !== null && selected.keys.includes(current.key) ? current.key : selected.key
		})
	});
}
