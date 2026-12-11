import { untrack } from 'svelte';
import { createUiEditSession, type UiEditSession } from '../../../store/ui-intents';
import type { WorkbenchSession } from '../../../store/workbench.svelte';
import type { NodeId, UiNodeDto } from '../../../types';
import type { CurveNodes } from './model';
import type { ParamNodeRef, DragPreview, BezierEasingPreview } from './types';
import type { createCurveParameterWriter } from './parameter-writer';
import { curveParametersWritable } from './admission';

interface Scope {
	host: WorkbenchSession;
	project: number;
	snapshot: number;
	owner: string;
	selection: string;
	parameters: ParamNodeRef[];
	label: string;
	prefix: string;
	origin: { x: number; y: number };
	moved: boolean;
	released: boolean;
	cancelled: boolean;
	edit: UiEditSession | null;
	opening: Promise<void> | null;
	keys: Map<NodeId, DragPreview> | null;
	bezier: Map<NodeId, BezierEasingPreview> | null;
}

/** Pointer ownership starts on press. History ownership starts only when there is a drag sample. */
export function createCurveEditGesture(context: {
	readonly session: WorkbenchSession | null;
	readonly nodes: CurveNodes | null;
	readonly owner: UiNodeDto;
	readonly selection: string;
	readonly busy: boolean;
	writer: ReturnType<typeof createCurveParameterWriter>;
	cancel(): void;
}) {
	let scope = $state.raw<Scope | null>(null);
	let closing: Promise<void> | null = null;
	let frame = 0;
	const current = (value: Scope) => {
		const session = context.session;
		return (
			!value.cancelled &&
			session === value.host &&
			session.status === 'connected' &&
			!session.loading.visible &&
			session.projectGeneration === value.project &&
			session.snapshotGeneration === value.snapshot &&
			context.owner.uuid === value.owner &&
			(value.released || context.selection === value.selection) &&
			context.nodes?.get(context.owner.node_id)?.uuid === value.owner &&
			curveParametersWritable(context.nodes, value.parameters)
		);
	};
	const flush = (value: Scope) => {
		if (!current(value) || !value.edit?.active) return;
		if (value.keys?.size) context.writer.keys(value.keys);
		if (value.bezier?.size) context.writer.bezier(value.bezier);
		value.keys = null;
		value.bezier = null;
	};
	const submit = (value: Scope) => {
		if (value.opening) {
			flush(value);
			return;
		}
		if ((!value.keys?.size && !value.bezier?.size) || !current(value)) return;
		const previous = closing;
		const edit = createUiEditSession(value.label, value.prefix, value.host);
		value.edit = edit;
		value.opening = (async () => {
			if (previous) await previous;
			if (!current(value)) return;
			await edit.begin();
			if (current(value) && edit.active) flush(value);
			else if (scope === value) context.cancel();
		})();
	};
	const schedule = () => {
		if (frame !== 0 || typeof window === 'undefined') return;
		frame = window.requestAnimationFrame(() => {
			frame = 0;
			if (scope) submit(scope);
		});
	};
	$effect(() => {
		const selected = context.selection;
		untrack(() => {
			if (scope && scope.selection !== selected) context.cancel();
		});
	});
	const accessible = $derived(
		scope === null || curveParametersWritable(context.nodes, scope.parameters)
	);
	$effect(() => {
		if (!accessible) untrack(() => context.cancel());
	});
	return {
		begin(
			label: string,
			prefix: string,
			parameters: ParamNodeRef[],
			origin: { x: number; y: number }
		): boolean {
			const session = context.session;
			if (
				!session ||
				session.status !== 'connected' ||
				session.loading.visible ||
				(session.hasActiveEditSession && !closing) ||
				context.busy ||
				session.projectGeneration === null ||
				context.nodes?.get(context.owner.node_id)?.uuid !== context.owner.uuid ||
				!curveParametersWritable(context.nodes, parameters)
			)
				return false;
			scope = {
				host: session,
				project: session.projectGeneration,
				snapshot: session.snapshotGeneration,
				owner: context.owner.uuid,
				selection: context.selection,
				parameters,
				label,
				prefix,
				origin,
				moved: false,
				released: false,
				cancelled: false,
				edit: null,
				opening: null,
				keys: null,
				bezier: null
			};
			return true;
		},
		moved(point: { x: number; y: number }) {
			if (!scope) return false;
			scope.moved ||= Math.hypot(point.x - scope.origin.x, point.y - scope.origin.y) >= 2;
			return scope.moved;
		},
		queueKeys(targets: Map<NodeId, DragPreview>) {
			if (!scope) return;
			scope.keys = targets;
			schedule();
		},
		queueBezier(targets: Map<NodeId, BezierEasingPreview>) {
			if (!scope) return;
			scope.bezier = targets;
			schedule();
		},
		finish(commit: boolean): Promise<void> | null {
			const value = scope;
			if (!value) return null;
			if (frame !== 0) window.cancelAnimationFrame(frame);
			frame = 0;
			if (commit && current(value)) {
				value.released = true;
				submit(value);
			} else {
				value.cancelled = true;
				value.keys = null;
				value.bezier = null;
			}
			scope = null;
			if (!value.opening) return null;
			const finished = (async () => {
				try {
					await value.opening;
					await Promise.allSettled(context.writer.pending());
				} finally {
					await value.edit?.end();
				}
			})();
			closing = finished.catch((error) => console.error('Curve edit closure failed', error));
			const task = closing;
			void task.then(() => {
				if (closing === task) closing = null;
			});
			return task;
		}
	};
}
