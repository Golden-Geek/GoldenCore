import { getContext, setContext, type Component } from 'svelte';
import type { ExtensionViewRequest } from '../../../generated/extension_contracts/ExtensionViewRequest';
import type { WorkbenchSession } from '../../../store/workbench.svelte';

export type ExtensionViewToolsProps = {
	view: ExtensionViewRequest;
	session: WorkbenchSession;
	invokeAction(id: string, input: unknown): Promise<unknown>;
};

const key = Symbol('extension view tools');

/** Adds trusted application controls beside a sandboxed text view. */
export function provideExtensionViewTools(tools: Component<ExtensionViewToolsProps>): void {
	setContext(key, tools);
}

export function useExtensionViewTools(): Component<ExtensionViewToolsProps> | undefined {
	return getContext(key);
}
