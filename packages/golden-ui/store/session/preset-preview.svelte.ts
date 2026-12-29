import type { UiPresetPreviewQuery } from '../../generated/rust_protocol/UiPresetPreviewQuery';
import type { UiPresetPreviewRequest } from '../../generated/rust_protocol/UiPresetPreviewRequest';
import type { UiPresetPreviewResponse } from '../../generated/rust_protocol/UiPresetPreviewResponse';
import type { UiPresetPreviewRow } from '../../generated/rust_protocol/UiPresetPreviewRow';

type VisibleKind = 'target' | 'preset';
type Hover = { token: symbol; uuid: string; kind: VisibleKind; aspect?: string };

export interface PresetPreviewScope {
	projectGeneration: number | null;
	snapshotGeneration: number;
	historyRevision: number;
	available: boolean;
}

interface PresetPreviewOptions {
	read:
		| ((request: UiPresetPreviewRequest, signal: AbortSignal) => Promise<UiPresetPreviewResponse>)
		| undefined;
	scope(): PresetPreviewScope;
	isLive(uuid: string): boolean;
}

const targetBatchSize = 64;
const presetBatchSize = 16;

export function createPresetPreviewStore(options: PresetPreviewOptions) {
	let enabled = $state(true);
	let preview = $state.raw<Map<string, UiPresetPreviewRow[]>>(new Map());
	let hovers: Hover[] = [];
	let appliedScope: PresetPreviewScope | null = null;
	let appliedHover: Hover | undefined;
	let controller: AbortController | null = null;
	let scheduled = false;
	const visible = { target: new Map<string, number>(), preset: new Map<string, number>() };
	const intersectionCallbacks = new Map<Element, (visible: boolean) => void>();
	let observer: IntersectionObserver | null = null;

	function activeHover(): Hover | undefined {
		return hovers.at(-1);
	}

	function refresh() {
		controller?.abort();
		controller = null;
		const hover = activeHover();
		if (
			!hover ||
			hover !== appliedHover ||
			!appliedScope ||
			!sameDocument(appliedScope) ||
			(hover.kind === 'preset' && !enabled)
		) {
			appliedScope = null;
			appliedHover = undefined;
			if (preview.size) preview = new Map();
		}
		if (!options.read || scheduled || !activeHover()) return;
		scheduled = true;
		queueMicrotask(() => {
			scheduled = false;
			void readVisible();
		});
	}

	function sameDocument(scope: PresetPreviewScope) {
		const current = options.scope();
		return (
			current.available &&
			current.projectGeneration === scope.projectGeneration &&
			current.snapshotGeneration === scope.snapshotGeneration
		);
	}
	function sameScope(scope: PresetPreviewScope) {
		return sameDocument(scope) && options.scope().historyRevision === scope.historyRevision;
	}

	async function readVisible() {
		const scope = options.scope();
		const hover = activeHover();
		if (
			!options.read ||
			!hover ||
			!scope.available ||
			scope.projectGeneration === null ||
			!options.isLive(hover.uuid)
		)
			return;
		if (hover.kind === 'preset' && !enabled) return;
		const kind = hover.kind === 'preset' ? 'target' : 'preset';
		const ids = [...visible[kind].keys()].filter(options.isLive);
		const batchSize = kind === 'target' ? targetBatchSize : presetBatchSize;
		if (!ids.length) return;
		const request = new AbortController();
		controller = request;
		const next = new Map<string, UiPresetPreviewRow[]>();
		try {
			for (let base = 0; base < ids.length; base += batchSize) {
				const batch = ids.slice(base, base + batchSize);
				const query: UiPresetPreviewQuery =
					kind === 'target'
						? { kind: 'targets', preset: hover.uuid, nodes: batch }
						: { kind: 'presets', source: hover.uuid, presets: batch, ...(hover.aspect ? { aspect: hover.aspect } : {}) };
				const response = await options.read(
					{ projectGeneration: scope.projectGeneration, query },
					request.signal
				);
				if (request.signal.aborted || !sameScope(scope) || !options.isLive(hover.uuid)) return;
				const requested = new Set(batch);
				for (const row of response.rows) {
					const key = kind === 'target' ? row.target.node : row.preset;
					if (
						!requested.has(key) ||
						!options.isLive(key) ||
						(kind === 'target' && row.preset !== hover.uuid)
					)
						continue;
					const entries = next.get(key) ?? [];
					entries.push(row);
					next.set(key, entries);
				}
			}
			appliedScope = scope;
			appliedHover = hover;
			preview = next;
		} catch {
			// Observational reads can be cancelled by project replacement or disconnect.
			if (!request.signal.aborted && controller === request) {
				appliedScope = null;
				preview = new Map();
			}
		} finally {
			if (controller === request) controller = null;
		}
	}

	function register(kind: VisibleKind, uuid: string): () => void {
		const nodes = visible[kind];
		const count = nodes.get(uuid) ?? 0;
		nodes.set(uuid, count + 1);
		if (!count && activeHover()?.kind !== kind) refresh();
		return () => {
			const remaining = (nodes.get(uuid) ?? 1) - 1;
			if (remaining > 0) nodes.set(uuid, remaining);
			else {
				nodes.delete(uuid);
				if (activeHover()?.kind !== kind) refresh();
			}
		};
	}

	function observe(element: Element, kind: VisibleKind, uuid: string): () => void {
		if (typeof IntersectionObserver === 'undefined') return register(kind, uuid);
		observer ??= new IntersectionObserver((entries) => {
			for (const entry of entries) intersectionCallbacks.get(entry.target)?.(entry.isIntersecting);
		});
		let release: (() => void) | null = null;
		intersectionCallbacks.set(element, (isVisible) => {
			if (isVisible) release ??= register(kind, uuid);
			else {
				release?.();
				release = null;
			}
		});
		observer.observe(element);
		return () => {
			observer?.unobserve(element);
			intersectionCallbacks.delete(element);
			release?.();
		};
	}

	function setHover(token: symbol, kind: VisibleKind, uuid: string, aspect?: string) {
		const previous = activeHover();
		if (previous?.token === token && previous.uuid === uuid && previous.kind === kind && previous.aspect === aspect) return;
		hovers = [...hovers.filter((hover) => hover.token !== token), { token, kind, uuid, aspect }];
		refresh();
	}

	function clearHover(token: symbol) {
		const previous = activeHover();
		hovers = hovers.filter((hover) => hover.token !== token);
		if (previous !== activeHover()) refresh();
	}

	function lookup(kind: VisibleKind, uuid: string) {
		// Access the reactive projection even when there is no applied request yet.
		const rows = preview.get(uuid);
		const hover = activeHover();
		return hover &&
			hover.kind !== kind &&
			appliedScope &&
			appliedHover === hover &&
			sameDocument(appliedScope) &&
			(hover.kind !== 'preset' || enabled) &&
			options.isLive(hover.uuid) &&
			options.isLive(uuid)
			? rows
			: undefined;
	}

	return {
		get enabled() {
			return enabled;
		},
		setEnabled(value: boolean) {
			if (value !== enabled) {
				enabled = value;
				refresh();
			}
		},
		refresh,
		register,
		observe,
		setHover,
		clearHover,
		resetHover() {
			hovers = [];
			refresh();
		},
		target(uuid: string, aspect: string | null = null) {
			return lookup('target', uuid)?.find((row) => row.target.aspect === aspect);
		},
		preset(uuid: string) {
			return lookup('preset', uuid)?.[0];
		}
	};
}

export type WorkbenchPresetPreview = ReturnType<typeof createPresetPreviewStore>;

/** Registers a preview receiver while visible and optionally starts previews on hover. */
export function observePresetPreview(
	element: Element,
	input: {
		preview: WorkbenchPresetPreview | undefined;
		kind: VisibleKind;
		uuid: string;
		aspect?: string;
		hover?: boolean;
		receive?: boolean;
	}
) {
	let current = input;
	let release = current.receive === false ? undefined : current.preview?.observe(element, current.kind, current.uuid);
	const token = Symbol('preset preview control');
	let over = false;
	function enter() {
		over = true;
		if (current.hover) current.preview?.setHover(token, current.kind, current.uuid, current.aspect);
	}
	function leave() {
		over = false;
		current.preview?.clearHover(token);
	}
	element.addEventListener('pointerenter', enter);
	element.addEventListener('pointerleave', leave);
	return {
		update(next: typeof input) {
			if (
				next.preview === current.preview &&
				next.kind === current.kind &&
				next.uuid === current.uuid &&
				next.aspect === current.aspect &&
				next.hover === current.hover &&
				next.receive === current.receive
			)
				return;
			current.preview?.clearHover(token);
			release?.();
			current = next;
			release = next.receive === false ? undefined : next.preview?.observe(element, next.kind, next.uuid);
			if (over && next.hover) next.preview?.setHover(token, next.kind, next.uuid, next.aspect);
		},
		destroy() {
			leave();
			element.removeEventListener('pointerenter', enter);
			element.removeEventListener('pointerleave', leave);
			release?.();
		}
	};
}
