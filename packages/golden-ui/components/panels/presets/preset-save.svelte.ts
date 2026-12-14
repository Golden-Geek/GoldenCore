import { getPanelByType, showPanel } from '../../../store/ui-panels';
import type { WorkbenchSession } from '../../../store/workbench.svelte';
import { PRESET_MANAGER_PANEL } from './preset-model';

export const presetSave = $state({
	request: null as { session: WorkbenchSession; generation: number | null; preset: string } | null
});

export function openPresetSave(session: WorkbenchSession, preset: string) {
	const panel =
		getPanelByType(PRESET_MANAGER_PANEL) ?? showPanel({ panelType: PRESET_MANAGER_PANEL });
	panel?.setActive();
	presetSave.request = { session, generation: session.projectGeneration, preset };
}
