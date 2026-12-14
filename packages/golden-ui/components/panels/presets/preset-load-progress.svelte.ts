import { untrack } from 'svelte';
import { SvelteMap } from 'svelte/reactivity';
import type { UiPresetLoadProgress } from '../../../generated/rust_protocol/UiPresetLoadProgress';
import { PRESET_LOADED_TOPIC } from '../../../store/session/custom-events.svelte';
import type { WorkbenchSession } from '../../../store/workbench.svelte';
import { currentPresetProject, inspectPreset } from './preset-operations';

const sampleIntervalMs = 90;

function createPresetLoadProgress(session: WorkbenchSession) {
	const samples = new SvelteMap<string, UiPresetLoadProgress>();
	let observers = 0;
	let stop: (() => void) | undefined;

	function start() {
		return $effect.root(() => {
			$effect(() => {
				const generation = session.projectGeneration;
				const snapshot = session.snapshotGeneration;
				untrack(() => samples.clear());
				if (!currentPresetProject(session, generation)) return;

				let disposed = false;
				let pending = false;
				let refreshRequested = false;
				let timer: ReturnType<typeof setTimeout>;
				const current = () =>
					!disposed &&
					session.snapshotGeneration === snapshot &&
					currentPresetProject(session, generation);

				async function refresh() {
					clearTimeout(timer);
					if (pending) {
						refreshRequested = true;
						return;
					}
					pending = true;
					try {
						const { loads } = await inspectPreset(session, { kind: 'activeLoads' });
						if (!current()) return;
						const active = new Set(loads.map((load) => load.preset));
						for (const preset of samples.keys()) {
							if (!active.has(preset)) samples.delete(preset);
						}
						for (const load of loads) {
							const previous = samples.get(load.preset);
							if (
								previous?.generation !== load.generation ||
								previous.elapsedFraction !== load.elapsedFraction
							) {
								samples.set(load.preset, load);
							}
						}
					} catch {
						if (current()) samples.clear();
					} finally {
						pending = false;
						if (current()) {
							if (refreshRequested) {
								refreshRequested = false;
								void refresh();
							} else if (samples.size) {
								timer = setTimeout(refresh, sampleIntervalMs);
							}
						}
					}
				}

				$effect(() => {
					// A committed load can start or interrupt several transitions in one engine turn.
					void session.getCustomEventSequence(PRESET_LOADED_TOPIC);
					untrack(() => void refresh());
				});

				return () => {
					disposed = true;
					clearTimeout(timer);
				};
			});
		});
	}

	return {
		get: (preset: string) => samples.get(preset),
		observe() {
			if (++observers === 1) stop = start();
			return () => {
				if (--observers === 0) {
					stop?.();
					stop = undefined;
					samples.clear();
				}
			};
		}
	};
}

const progressBySession = new WeakMap<WorkbenchSession, ReturnType<typeof createPresetLoadProgress>>();

export function presetLoadProgress(session: WorkbenchSession) {
	let progress = progressBySession.get(session);
	if (!progress) {
		progress = createPresetLoadProgress(session);
		progressBySession.set(session, progress);
	}
	return progress;
}
