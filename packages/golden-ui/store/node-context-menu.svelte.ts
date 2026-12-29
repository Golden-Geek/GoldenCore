import type { NodeId } from '../types';
import type { CreationSelectionPolicy } from './ui-intents';
import type { ContextMenuItem } from '../components/common/context-menu';

export const nodeContextMenuState = $state({
	nodeId: null as NodeId | null,
	position: { x: 0, y: 0 },
	showChildCreation: true,
	creationSelection: 'created' as CreationSelectionPolicy,
	additionalItems: [] as ContextMenuItem[],
	presetAspect: undefined as string | undefined
});

export const openNodeContextMenu = (
	nodeId: NodeId,
	x: number,
	y: number,
	options: {
		showChildCreation?: boolean;
		creationSelection?: CreationSelectionPolicy;
		additionalItems?: ContextMenuItem[];
		presetAspect?: string;
	} = {}
): void => {
	nodeContextMenuState.nodeId = nodeId;
	nodeContextMenuState.position = { x, y };
	nodeContextMenuState.showChildCreation = options.showChildCreation ?? true;
	nodeContextMenuState.creationSelection = options.creationSelection ?? 'created';
	nodeContextMenuState.additionalItems = options.additionalItems ?? [];
	nodeContextMenuState.presetAspect = options.presetAspect;
};

export const closeNodeContextMenu = (): void => {
	nodeContextMenuState.nodeId = null;
	nodeContextMenuState.position = { x: 0, y: 0 };
	nodeContextMenuState.showChildCreation = true;
	nodeContextMenuState.creationSelection = 'created';
	nodeContextMenuState.additionalItems = [];
	nodeContextMenuState.presetAspect = undefined;
};
