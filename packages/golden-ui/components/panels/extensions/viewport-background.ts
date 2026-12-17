import { getContext, setContext, type Component } from 'svelte';
import type { ExtensionViewDescriptor } from '../../../generated/extension_contracts/ExtensionViewDescriptor';
import type { WorkbenchSession } from '../../../store/workbench.svelte';
import type { UiNodeDto } from '../../../types';

type ViewportBackground = Component<{
	target: UiNodeDto;
	session: WorkbenchSession;
	onaspect: (aspect: number) => void;
}>;

type ResolveBackground = (
	view: ExtensionViewDescriptor,
	target: UiNodeDto,
	session: WorkbenchSession
) => ViewportBackground | undefined;

const key = Symbol('extension viewport background');

/** Allows a trusted application UI to present its own output on an extension viewport. */
export function provideExtensionViewportBackground(resolve: ResolveBackground): void {
	setContext(key, resolve);
}

export function useExtensionViewportBackground(): ResolveBackground | undefined {
	return getContext(key);
}
