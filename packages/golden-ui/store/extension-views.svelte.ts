import type { ExtensionViewDescriptor } from '../generated/extension_contracts/ExtensionViewDescriptor';
import type { WorkbenchSession } from './workbench.svelte';

export const EXTENSION_VIEW_PANEL = 'extension-view';

let catalog = $state<{ session: WorkbenchSession; views: ExtensionViewDescriptor[] }>();

export function updateExtensionViews(session: WorkbenchSession, views: ExtensionViewDescriptor[]) {
	catalog = { session, views };
}

export function extensionViews(session: WorkbenchSession | null) {
	return catalog?.session === session ? catalog.views : [];
}
