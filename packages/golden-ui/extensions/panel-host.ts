import { isCssUnit } from '../css-value';
import type { JsonValue } from '../generated/rust_protocol/serde_json/JsonValue';
import type { WorkbenchSession } from '../store/workbench/session-types';
import type { UiAppendExtensionRecord } from '../generated/rust_protocol/UiAppendExtensionRecord';
import type { UiExtensionRecord } from '../generated/rust_protocol/UiExtensionRecord';
import { isRecord, toRustParamValue } from '../transport/codecs/values';
import type { NodeId, ParamValue, UiEditIntent, UiExtensionPanel, UiNodeDto } from '../types';
import type { ExtensionPanelControls, ExtensionPanelTarget } from './panel';

export const extensionPanelCatalogContext = Symbol('Golden extension panel catalog');
const emptyReference = '00000000-0000-0000-0000-000000000000';

export function newPanelNonce(): string {
	const bytes = crypto.getRandomValues(new Uint8Array(16));
	return Array.from(bytes, (byte) => byte.toString(16).padStart(2, '0')).join('');
}

export interface ExtensionPanelCatalog {
	readonly status: 'loading' | 'available' | 'unavailable';
	find(id: string): UiExtensionPanel | undefined;
}

export function resolvePanelTarget(
	session: WorkbenchSession,
	panel: UiExtensionPanel,
	boundUuid?: string
): UiNodeDto | undefined {
	const { nodesById, parentById } = session.graph.state;
	const supports = (node: UiNodeDto): boolean =>
		node.extension?.available === true && panel.node_types.includes(node.extension.type_id);
	if (boundUuid) {
		const node = nodesById.getByUuid(boundUuid);
		return node && supports(node) ? node : undefined;
	}
	for (const selection of session.selectedNodesIds) {
		let id: NodeId | undefined = selection;
		while (id !== undefined) {
			const node = nodesById.get(id);
			if (node?.extension) {
				if (supports(node)) return node;
				break;
			}
			id = parentById.get(id);
		}
	}
}

export function readPanelControls(value: unknown): ExtensionPanelControls {
	if (!isRecord(value)) throw new Error('Invalid extension panel controls');
	const paths = (list: unknown): string[] | undefined => {
		if (list === undefined) return undefined;
		if (
			!Array.isArray(list) ||
			list.length > 32 ||
			!list.every((path) => typeof path === 'string' && path.length > 0 && path.length <= 256)
		) {
			throw new Error('Invalid extension panel control paths');
		}
		return [...new Set<string>(list)];
	};
	return { inspector: paths(value.inspector), outliner: paths(value.outliner) };
}

export function panelNodes(session: WorkbenchSession, target: UiNodeDto): Map<string, UiNodeDto> {
	const fields = new Map<string, UiNodeDto>();
	const children = [...target.children].reverse();
	while (children.length) {
		const node = session.getNodeData(children.pop()!);
		if (!node?.decl_id || node.decl_id.startsWith('record:') || node.extension) continue;
		if (node.data.kind === 'parameter') {
			fields.set(node.decl_id, node);
		} else if (node.node_type === 'folder') {
			fields.set(node.decl_id, node);
			for (let index = node.children.length - 1; index >= 0; index--)
				children.push(node.children[index]);
		}
	}
	return fields;
}

function panelFields(session: WorkbenchSession, target: UiNodeDto): Map<string, UiNodeDto> {
	return new Map(
		[...panelNodes(session, target)].filter(([, node]) => node.data.kind === 'parameter')
	);
}

export function projectPanelTarget(
	session: WorkbenchSession,
	target: UiNodeDto | undefined
): ExtensionPanelTarget | null {
	if (!target?.extension) return null;
	const parameters: ExtensionPanelTarget['parameters'] = [];
	for (const [path, node] of panelFields(session, target)) {
		if (node.data.kind !== 'parameter') continue;
		const { param } = node.data;
		const value: ParamValue =
			param.value.kind === 'reference'
				? { kind: 'reference', uuid: param.value.uuid }
				: param.value;
		parameters.push({ path, label: node.meta.label, value, readOnly: param.read_only });
	}
	return {
		uuid: target.uuid,
		typeId: target.extension.type_id,
		schemaVersion: target.extension.schema_version,
		label: target.meta.label,
		parameters
	};
}

function readEditValue(
	value: unknown,
	kind: ParamValue['kind'],
	allowedReferences: Set<string>
): ParamValue {
	if (isRecord(value) && value.kind === kind) {
		const payload = value.value;
		switch (kind) {
			case 'trigger':
				return { kind };
			case 'bool':
				if (typeof payload === 'boolean') return { kind, value: payload };
				break;
			case 'int':
				if (typeof payload === 'number' && Number.isSafeInteger(payload))
					return { kind, value: payload };
				break;
			case 'float':
				if (typeof payload === 'number' && Number.isFinite(payload))
					return { kind, value: payload };
				break;
			case 'str':
			case 'file':
			case 'enum':
				if (typeof payload === 'string') return { kind, value: payload };
				break;
			case 'css_value':
				if (typeof payload === 'number' && Number.isFinite(payload) && isCssUnit(value.unit)) {
					return { kind, value: payload, unit: value.unit };
				}
				break;
			case 'vec2':
			case 'vec3':
			case 'color': {
				const size = kind === 'vec2' ? 2 : kind === 'vec3' ? 3 : 4;
				if (Array.isArray(payload) && payload.length === size && payload.every(Number.isFinite)) {
					return { kind, value: payload } as ParamValue;
				}
				break;
			}
			case 'bytes':
				if (
					Array.isArray(payload) &&
					payload.length <= 1_048_576 &&
					payload.every((byte) => Number.isInteger(byte) && byte >= 0 && byte <= 255)
				) {
					return { kind, value: payload };
				}
				break;
			case 'reference':
				if (
					typeof value.uuid === 'string' &&
					(value.uuid === emptyReference || allowedReferences.has(value.uuid))
				) {
					return { kind, uuid: value.uuid };
				}
		}
	}
	throw new Error(`Invalid ${kind} parameter value`);
}

function encodeRecord(
	value: unknown,
	allowedReferences: Set<string>,
	budget: { remaining: number },
	depth = 0
): UiExtensionRecord {
	if (!isRecord(value) || depth > 12 || --budget.remaining < 0)
		throw new Error('Invalid extension record');
	const { values = {}, collections = {} } = value;
	if (!isRecord(values) || !isRecord(collections))
		throw new Error('Invalid extension record fields or collections');
	const fields = Object.entries(values);
	budget.remaining -= fields.length;
	if (budget.remaining < 0) throw new Error('Extension record exceeds the node budget');
	return {
		values: Object.fromEntries(
			fields.map(([path, value]) => {
				if (!isRecord(value) || typeof value.kind !== 'string')
					throw new Error('Invalid extension record parameter');
				return [
					path,
					toRustParamValue(
						readEditValue(value, value.kind as ParamValue['kind'], allowedReferences)
					)
				];
			})
		),
		collections: Object.fromEntries(
			Object.entries(collections).map(([path, rows]) => {
				if (!Array.isArray(rows) || rows.length > 4096)
					throw new Error('Invalid extension collection');
				return [path, rows.map((row) => encodeRecord(row, allowedReferences, budget, depth + 1))];
			})
		)
	};
}

export async function dispatchPanelCall(
	message: Record<string, unknown>,
	context: {
		session: WorkbenchSession;
		panel: UiExtensionPanel;
		generation: number;
		signal: AbortSignal;
		boundUuid?: string;
	}
): Promise<JsonValue> {
	const { session, panel, generation, signal, boundUuid } = context;
	if (
		signal.aborted ||
		session.projectGeneration !== generation ||
		session.status !== 'connected'
	) {
		throw new Error('The originating Golden project is no longer active');
	}
	if (message.kind === 'invoke') {
		if (typeof message.operation !== 'string' || !panel.operations.includes(message.operation)) {
			throw new Error('This panel has no access to the requested operation');
		}
		const invoke = session.client.invokeExtensionOperation;
		if (!invoke) throw new Error('Extension operations are unavailable');
		const input = JSON.stringify(message.input);
		if (input === undefined || input.length > 1_048_576)
			throw new Error('Invalid extension operation input');
		const result = await invoke(
			{ project_generation: generation, operation: message.operation, input: JSON.parse(input) },
			signal
		);
		if (
			signal.aborted ||
			result.project_generation !== generation ||
			session.projectGeneration !== generation
		) {
			throw new Error('The originating Golden project is no longer active');
		}
		return result.value;
	}

	const target = resolvePanelTarget(session, panel, boundUuid);
	if (!target || target.uuid !== message.target)
		throw new Error('This panel has no access to the requested node');
	const fields = panelFields(session, target);
	const allowedReferences = new Set([
		target.uuid,
		...Array.from(fields.values(), (node) => node.uuid)
	]);
	if (message.kind === 'appendRecord') {
		if (typeof message.collection !== 'string') throw new Error('Invalid extension collection');
		const payload: UiAppendExtensionRecord = {
			target: target.uuid,
			collection: message.collection,
			record: encodeRecord(message.record, allowedReferences, { remaining: 8192 })
		};
		const encoded = JSON.stringify(payload);
		if (encoded.length > 1_048_576) throw new Error('Extension record exceeds the request budget');
		const result = await session.invokeAppOperation({
			kind: 'invokeAppOperation',
			namespace: 'golden.extensions',
			operation: 'append-record',
			payload: JSON.parse(encoded)
		});
		if (signal.aborted || session.projectGeneration !== generation)
			throw new Error('The originating Golden project is no longer active');
		if (!isRecord(result) || typeof result.uuid !== 'string')
			throw new Error('Invalid append record result');
		return { uuid: result.uuid };
	}
	if (message.kind === 'select') {
		const selected =
			message.path === undefined
				? target
				: typeof message.path === 'string'
					? fields.get(message.path)
					: undefined;
		if (!selected) throw new Error('The requested parameter is unavailable');
		session.selectNode(selected.node_id);
		return null;
	}
	if (
		message.kind !== 'edit' ||
		!Array.isArray(message.edits) ||
		message.edits.length < 1 ||
		message.edits.length > 128
	) {
		throw new Error('Invalid extension panel request');
	}
	const changes = message.edits.map((edit: unknown): UiEditIntent => {
		const node =
			isRecord(edit) && typeof edit.path === 'string' ? fields.get(edit.path) : undefined;
		if (!isRecord(edit) || node?.data.kind !== 'parameter' || node.data.param.read_only) {
			throw new Error('The requested parameter is unavailable for editing');
		}
		return {
			kind: 'setParam',
			node: node.node_id,
			value: readEditValue(edit.value, node.data.param.value.kind, allowedReferences),
			behaviour: node.data.param.event_behaviour
		};
	});
	const client_edit_id = `extension-panel-${newPanelNonce()}`;
	const label =
		(typeof message.label === 'string' ? message.label.trim().slice(0, 160) : '') ||
		`Edit ${target.meta.label}`;
	await session.sendIntents([
		{ kind: 'beginEdit', client_edit_id, label },
		...changes,
		{ kind: 'endEdit', client_edit_id }
	]);
	return null;
}
