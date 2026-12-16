import type { NodeId, UiEditIntent } from '../types';
import { canEditParameterValue } from './parameter-value-access';
import type { AppliedIntentObserver } from './session/intent-sender';
import { createUiEditSession } from './ui-intents';
import type { WorkbenchSession } from './workbench.svelte';

export type NumericParameterEdit = Extract<UiEditIntent, { kind: 'setParam' }> & {
	value: { kind: 'int' | 'float'; value: number };
};

/** Live typed writes with one Undo group and at most one in-flight and one pending sample. */
export function openLiveNumericEdit(
	host: WorkbenchSession,
	label: string,
	parameters: readonly NodeId[],
	onError: (error: unknown) => void,
	write: (edits: NumericParameterEdit[], applied: AppliedIntentObserver) => Promise<unknown> = (
		edits,
		applied
	) => host.sendIntents(edits, applied)
) {
	const generation = host.snapshotGeneration;
	const revision = host.graphTransitionRevision;
	const targets = parameters
		.map((id) => {
			const node = host.getNodeData(id);
			if (node?.data.kind !== 'parameter' || !canEditParameterValue(node)) return null;
			const param = node.data.param;
			const value = host.editOperations.get(id, node.uuid) ?? param.value;
			if (value.kind !== 'int' && value.kind !== 'float') return null;
			return { id, uuid: node.uuid, value, behaviour: param.event_behaviour };
		})
		.filter((target) => target !== null);
	if (!targets.length || targets.length !== parameters.length) return null;
	const initial = targets.map((target) => target.value.value);
	const operation = host.editOperations.open({
		current: () =>
			host.status === 'connected' &&
			!host.loading.visible &&
			host.snapshotGeneration === generation &&
			host.graphTransitionRevision === revision &&
			targets.every(({ id, uuid }) => {
				const node = host.getNodeData(id);
				return node?.uuid === uuid && canEditParameterValue(node);
			}),
		build(scope) {
			const group = createUiEditSession(label, 'live-number', host, scope.applied);
			let accepted = initial;
			let requested = initial;
			let pending: number[] | null = null;
			let running: Promise<void> | null = null;
			const intents = (values: number[]): NumericParameterEdit[] =>
				targets.map(({ id, value, behaviour }, index) => ({
					kind: 'setParam',
					node: id,
					value: { kind: value.kind, value: values[index] },
					behaviour
				}));
			const drain = () => {
				if (running) return running;
				const task = (async () => {
					await scope.ready;
					while (pending && scope.current) {
						const values = pending;
						pending = null;
						const edits = intents(values).filter((_, index) => values[index] !== accepted[index]);
						if (!edits.length) continue;
						if (!group.active) {
							await group.begin();
							if (!scope.current) return;
							if (!group.active) throw new Error('Could not start ' + label);
						}
						await write(edits, scope.applied);
						accepted = values;
					}
				})();
				running = task;
				const clear = () => {
					running = null;
				};
				void task.then(clear, clear);
				return task;
			};
			return {
				update(values: number[]) {
					if (!scope.current || values.every((value, index) => value === requested[index]))
						return Promise.resolve();
					requested = values;
					pending = values;
					scope.publish(intents(values));
					return drain();
				},
				async finish() {
					try {
						while (scope.current && (running || pending)) await drain();
					} finally {
						await group.end();
					}
				},
				async cancel() {
					pending = null;
					try {
						await running;
					} finally {
						await group.end();
					}
				}
			};
		}
	});
	if (!operation) return null;
	let failed = false;
	const report = (error: unknown) => {
		if (failed) return;
		failed = true;
		onError(error);
		void operation.cancel().catch(() => {});
	};
	return {
		update(values: number[]) {
			void operation.work.update(values).catch(report);
		},
		finish(restore = false) {
			if (restore) void operation.work.update(initial).catch(report);
			void operation.confirm().catch(report);
		},
		cancel() {
			void operation.cancel().catch(report);
		}
	};
}
