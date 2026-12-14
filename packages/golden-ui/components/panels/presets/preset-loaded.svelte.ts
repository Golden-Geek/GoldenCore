import { untrack } from 'svelte';
import type { WorkbenchSession } from '../../../store/workbench.svelte';
import { initialLastLoadedPreset, PRESET_LOADED_TOPIC } from './preset-operations';

export function observeLastLoadedPreset(
	session: () => WorkbenchSession | null,
	source: () => string | undefined
) {
	let initial = $state.raw<{ owner: WorkbenchSession; generation: number; uuid: string | null }>();
	const event = $derived(
		source() ? session()?.getCustomEventPayload<string>(PRESET_LOADED_TOPIC) : null
	);

	$effect(() => {
		const owner = session();
		const generation = owner?.snapshotGeneration;
		const node = source();
		if (
			!owner ||
			generation === undefined ||
			!node ||
			event ||
			owner.status !== 'connected' ||
			owner.loading.visible
		)
			return;
		let disposed = false;
		void untrack(() => initialLastLoadedPreset(owner, node)).then((uuid) => {
			if (!disposed) initial = { owner, generation, uuid };
		});
		return () => {
			disposed = true;
		};
	});

	return {
		get uuid() {
			if (event) return event;
			const owner = session();
			return initial && initial.owner === owner && initial.generation === owner?.snapshotGeneration
				? initial.uuid
				: null;
		}
	};
}
