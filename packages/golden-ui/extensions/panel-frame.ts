import { setContext } from 'svelte';
import type { WorkbenchSession } from '../store/workbench/session-types';
import type { UiExtensionPanel, UiNodeDto } from '../types';
import type { ExtensionPanelFrame } from './panel';

export const extensionPanelFrameContext = Symbol('Golden extension panel frame provider');

export type ExtensionPanelFrameProvider = (request: {
	session: WorkbenchSession;
	panel: UiExtensionPanel;
	target: UiNodeDto;
	after?: string;
	signal: AbortSignal;
}) => Promise<ExtensionPanelFrame | null>;

/** Give panels in this workbench access to app-rendered frames for supported targets. */
export function provideExtensionPanelFrames(provider: ExtensionPanelFrameProvider): void {
	setContext(extensionPanelFrameContext, provider);
}
