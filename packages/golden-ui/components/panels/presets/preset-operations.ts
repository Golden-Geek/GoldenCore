import type { UiPresetEdit } from '../../../generated/rust_protocol/UiPresetEdit';
import type { UiPresetEditResult } from '../../../generated/rust_protocol/UiPresetEditResult';
import type { UiPresetQuery } from '../../../generated/rust_protocol/UiPresetQuery';
import type { UiPresetQueryResult } from '../../../generated/rust_protocol/UiPresetQueryResult';
import { appState, type WorkbenchSession } from '../../../store/workbench.svelte';

const namespace = 'golden.presets';
export const PRESET_LOADED_TOPIC = 'golden.presets.loaded';

const loadedQueries = new WeakMap<
	WorkbenchSession,
	{ generation: number; result: Promise<string | null> }
>();

export function initialLastLoadedPreset(session: WorkbenchSession, source: string) {
	const generation = session.snapshotGeneration;
	const cached = loadedQueries.get(session);
	if (cached?.generation === generation) return cached.result;
	const result = inspectPreset(session, { kind: 'forSource', source })
		.then((value) => value.lastLoaded)
		.catch(() => {
			if (loadedQueries.get(session)?.result === result) loadedQueries.delete(session);
			return null;
		});
	loadedQueries.set(session, { generation, result });
	return result;
}

export async function inspectPreset<K extends UiPresetQuery['kind']>(
	session: WorkbenchSession,
	query: Extract<UiPresetQuery, { kind: K }>
): Promise<Extract<UiPresetQueryResult, { kind: K }>> {
	const result = (await session.invokeAppOperation(
		{ kind: 'invokeAppOperation', namespace, operation: 'inspect', payload: query },
		undefined,
		{ activity: 'background' }
	)) as UiPresetQueryResult;
	if (result.kind !== query.kind) throw new Error('Unexpected preset inspection result.');
	return result as Extract<UiPresetQueryResult, { kind: K }>;
}

export async function editPreset(
	session: WorkbenchSession,
	payload: UiPresetEdit
): Promise<UiPresetEditResult> {
	return (await session.invokeAppOperation({
		kind: 'invokeAppOperation',
		namespace,
		operation: 'edit',
		payload
	})) as UiPresetEditResult;
}

export function currentPresetProject(
	session: WorkbenchSession,
	generation: number | null
): boolean {
	return (
		appState.session === session &&
		session.projectGeneration === generation &&
		session.status === 'connected' &&
		!session.loading.visible
	);
}
