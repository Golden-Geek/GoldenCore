import type { PanelSpawnRequest } from '../dockview/panel-types';
import type { JsonValue } from '../generated/rust_protocol/serde_json/JsonValue';
import type { ParamValue } from '../types';

export const extensionPanelProtocol = 'golden.extension.panel.v1';
export const extensionPanelTypePrefix = 'golden.extension.panel:';

/** Open an installed editor through the workbench panel controller. */
export function extensionPanelRequest(id: string, targetUuid?: string): PanelSpawnRequest {
	return {
		panelType: `${extensionPanelTypePrefix}${id}`,
		params: { extensionTargetUuid: targetUuid ?? null }
	};
}

export interface ExtensionPanelParameter {
	path: string;
	label: string;
	value: ParamValue;
	readOnly: boolean;
}

export interface ExtensionPanelTarget {
	uuid: string;
	typeId: string;
	schemaVersion: number;
	label: string;
	parameters: ExtensionPanelParameter[];
}

export interface ExtensionPanelEdit {
	path: string;
	value: ParamValue;
}

/** Schema-relative parameter values and nested collections committed as a single record. */
export interface ExtensionPanelRecord {
	values?: Record<string, ParamValue>;
	collections?: Record<string, ExtensionPanelRecord[]>;
}

/** An encoded frame from the app's renderer and the dimensions of its source. */
export interface ExtensionPanelFrame {
	tag: string;
	image: Blob;
	extent: { width: number; height: number };
}

/** Host-rendered controls identified by paths in the panel target's schema. */
export interface ExtensionPanelControls {
	/** Parameter or folder paths to render with Golden's standard Inspector. */
	inspector?: readonly string[];
	/** Collection paths to expose as a selectable Outliner. */
	outliner?: readonly string[];
}

export type ExtensionPanelCall =
	| { kind: 'edit'; target: string; edits: ExtensionPanelEdit[]; label?: string }
	| { kind: 'select'; target: string; path?: string }
	| { kind: 'appendRecord'; target: string; collection: string; record: ExtensionPanelRecord }
	| { kind: 'controls'; controls: ExtensionPanelControls }
	| { kind: 'frame'; after?: string }
	| { kind: 'input'; name: string; bytes: Uint8Array }
	| { kind: 'invoke'; operation: string; input: JsonValue };

export type ExtensionPanelMessage =
	| { kind: 'target'; target: ExtensionPanelTarget | null }
	| { kind: 'visibility'; visible: boolean }
	| { kind: 'frame'; id: number; frame: ExtensionPanelFrame | null }
	| { kind: 'result'; id: number; value: JsonValue }
	| { kind: 'error'; id: number; message: string }
	| { kind: 'close' };

export interface ExtensionPanelConnection {
	/** Observe the selected extension node or the node bound to this editor by the app. */
	observeTarget(listener: (target: ExtensionPanelTarget | null) => void): () => void;
	/** Observe dock visibility to suspend work that is only needed while editing. */
	observeVisibility(listener: (visible: boolean) => void): () => void;
	/** Show native workbench controls alongside the sandboxed panel content. */
	showControls(controls: ExtensionPanelControls): Promise<void>;
	/** Submit parameter changes through Golden history as one edit. */
	edit(target: string, edits: ExtensionPanelEdit[], label?: string): Promise<void>;
	/** Append a record to a collection declared on the target. Returns the new row UUID. */
	appendRecord(target: string, collection: string, record: ExtensionPanelRecord): Promise<string>;
	/** Select the target node or one of its declared parameters in the workbench. */
	select(target: string, path?: string): Promise<void>;
	/** Pull the latest frame for this editor's target. Returns null when no new frame is available. */
	pullFrame(after?: string): Promise<ExtensionPanelFrame | null>;
	/** Submit opaque input to a named endpoint provided by the embedding app. */
	writeInput(name: string, bytes: Uint8Array): Promise<void>;
	/** Invoke a WebAssembly operation listed in this panel's manifest declaration. */
	invoke(operation: string, input: JsonValue): Promise<JsonValue>;
	close(): void;
}

/** Connect a bundled extension panel to the Golden workbench that embeds it. */
export function connectExtensionPanel(): ExtensionPanelConnection {
	const challenge = new URLSearchParams(location.hash.slice(1)).get('goldenPanel');
	if (window.parent === window || !challenge)
		throw new Error('This panel requires a Golden workbench');
	const { port1: port, port2: hostPort } = new MessageChannel();
	const listeners = new Set<(target: ExtensionPanelTarget | null) => void>();
	const visibilityListeners = new Set<(visible: boolean) => void>();
	interface PendingCall {
		resolve(value: JsonValue | ExtensionPanelFrame): void;
		reject(error: Error): void;
		timer: ReturnType<typeof setTimeout>;
	}
	const pending = new Map<number, PendingCall>();
	let target: ExtensionPanelTarget | null = null;
	let visible = false;
	let sequence = 0;
	let closed = false;
	const close = () => {
		if (closed) return;
		closed = true;
		port.close();
		listeners.clear();
		visibilityListeners.clear();
		for (const { reject, timer } of pending.values()) {
			clearTimeout(timer);
			reject(new Error('The Golden panel connection closed'));
		}
		pending.clear();
	};
	port.onmessage = ({ data }: MessageEvent<ExtensionPanelMessage>) => {
		if (data.kind === 'close') {
			close();
			return;
		}
		if (data.kind === 'target') {
			target = data.target;
			for (const listener of listeners) listener(target);
			return;
		}
		if (data.kind === 'visibility') {
			visible = data.visible;
			for (const listener of visibilityListeners) listener(visible);
			return;
		}
		const call = pending.get(data.id);
		if (!call) return;
		clearTimeout(call.timer);
		pending.delete(data.id);
		if (data.kind === 'result') call.resolve(data.value);
		else if (data.kind === 'frame') call.resolve(data.frame);
		else call.reject(new Error(data.message));
	};
	const request = <T extends JsonValue | ExtensionPanelFrame>(
		call: ExtensionPanelCall
	): Promise<T> => {
		if (closed) return Promise.reject(new Error('The Golden panel connection closed'));
		return new Promise((resolve, reject) => {
			const id = ++sequence;
			port.postMessage({ ...call, id });
			const timeout = call.kind === 'edit' ? 150000 : 15000;
			const timer = setTimeout(() => {
				pending.delete(id);
				reject(new Error('The Golden panel request timed out before confirmation'));
			}, timeout);
			pending.set(id, { resolve: (value) => resolve(value as T), reject, timer });
		});
	};
	window.parent.postMessage({ protocol: extensionPanelProtocol, challenge }, '*', [hostPort]);
	return {
		observeTarget(listener) {
			listeners.add(listener);
			listener(target);
			return () => listeners.delete(listener);
		},
		observeVisibility(listener) {
			visibilityListeners.add(listener);
			listener(visible);
			return () => visibilityListeners.delete(listener);
		},
		async showControls(controls) {
			await request({ kind: 'controls', controls });
		},
		async edit(node, edits, label) {
			await request({ kind: 'edit', target: node, edits, label });
		},
		async appendRecord(target, collection, record) {
			const result = await request<JsonValue>({ kind: 'appendRecord', target, collection, record });
			if (
				!result ||
				typeof result !== 'object' ||
				Array.isArray(result) ||
				typeof result.uuid !== 'string'
			)
				throw new Error('Invalid append record result');
			return result.uuid;
		},
		async select(node, path) {
			await request({ kind: 'select', target: node, path });
		},
		pullFrame(after) {
			return request<ExtensionPanelFrame | null>({ kind: 'frame', after });
		},
		async writeInput(name, bytes) {
			await request({ kind: 'input', name, bytes });
		},
		invoke(operation, input) {
			return request<JsonValue>({ kind: 'invoke', operation, input });
		},
		close
	};
}
