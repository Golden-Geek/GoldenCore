import { setContext, type Component, type Snippet } from 'svelte';
import type { WorkbenchSession } from '../store/workbench/session-types';
import type { UiExtensionPanel, UiNodeDto } from '../types';

export const extensionPanelViewContext = Symbol('Golden extension panel view');
export const extensionPanelInputContext = Symbol('Golden extension panel input');

export interface ExtensionPanelViewProps {
	session: WorkbenchSession;
	target: UiNodeDto | undefined;
	visible: boolean;
	packagePanel?: Snippet;
}

export interface ExtensionPanelView {
	component: Component<ExtensionPanelViewProps>;
	/** Keep the package's sandboxed UI available as a slot beside the host surface. */
	embedPackage?: boolean;
}

export type ExtensionPanelViewProvider = (
	panel: UiExtensionPanel,
	target: UiNodeDto | undefined
) => ExtensionPanelView | undefined;

/** Mount a trusted app view for an extension panel, such as a GPU-backed editor viewport. */
export function provideExtensionPanelViews(provider: ExtensionPanelViewProvider): void {
	setContext(extensionPanelViewContext, provider);
}

export type ExtensionPanelInputProvider = (input: {
	session: WorkbenchSession;
	panel: UiExtensionPanel;
	target: UiNodeDto;
	name: string;
	bytes: Uint8Array;
}) => Promise<void>;

/** Route opaque package input to endpoints exposed for the bound extension node. */
export function provideExtensionPanelInputs(provider: ExtensionPanelInputProvider): void {
	setContext(extensionPanelInputContext, provider);
}
