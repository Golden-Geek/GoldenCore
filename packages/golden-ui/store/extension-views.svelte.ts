import type { ExtensionViewDescriptor } from '../generated/extension_contracts/ExtensionViewDescriptor';
import type { UiNodeDto } from '../types';
import { appState } from './workbench.svelte';
import type { WorkbenchSession } from './workbench.svelte';
import { getPanelByType, showPanel } from './ui-panels';

export const EXTENSION_VIEW_PANEL = 'extension-view';

let catalog = $state<{ session: WorkbenchSession; views: ExtensionViewDescriptor[] }>();

export function updateExtensionViews(session: WorkbenchSession, views: ExtensionViewDescriptor[]) {
	catalog = { session, views };
}

export function extensionViews(session: WorkbenchSession | null) {
	return catalog?.session === session ? catalog.views : [];
}

export function openExtensionView(session: WorkbenchSession, view: ExtensionViewDescriptor, target: UiNodeDto) {
	const current = session.getNodeData(target.node_id);
	if (
		session.status !== 'connected' ||
		current?.uuid !== target.uuid ||
		current.authored_type !== view.target ||
		!session.isNodeEnabledInHierarchy(target.node_id) ||
		!extensionViews(session).some((entry) => entry.id === view.id && entry.generation === view.generation)
	) return;
	const panel = appState.panels?.resolveExtensionPanel?.(view, current);
	if (panel) {
		showPanel(panel);
		return;
	}
	const anchor = getPanelByType(EXTENSION_VIEW_PANEL) ?? getPanelByType('outliner');
	showPanel({
		panelType: EXTENSION_VIEW_PANEL,
		panelId: `${EXTENSION_VIEW_PANEL}:${view.id}:${target.uuid}`,
		title: `${view.label} · ${current.meta.label}`,
		position: anchor ? {
			referencePanelId: anchor.panelId,
			direction: anchor.panelType === EXTENSION_VIEW_PANEL ? 'within' : 'right'
		} : undefined,
		params: { editor: view.id, targetUuid: target.uuid }
	});
}
