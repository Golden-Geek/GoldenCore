import { defineExtension, schema } from '@golden/sdk';

const owner = 'studio.wasm';
const packed = schema.document(schema.packedArray('u32', 262144, 1));
const record = schema.document(schema.record([
	schema.field('z', schema.number()),
	schema.field('a', schema.named('samples'))
]), [schema.definition('samples', schema.list(schema.number(), 5))]);
const bulk = {
	owner, key: 'studio.wasm.bulk@1', minor: 0, documentation: 'Transform bounded test samples.',
	input: packed, output: packed, contribution: null, participation: ['provide'],
	cardinality: 'single', selection: 'project', classes: ['wasm'],
	budget: { maxInputBytes: 1048576, maxOutputBytes: 1048576, timeoutMs: 1000 },
	permissions: [], fallback: 'rejectInvocation', preparation: 'prepare', retirement: 'cancel',
	defaultImplementation: null
} as const;
const structured = {
	owner, key: 'studio.wasm.record@1', minor: 0, documentation: 'Transform bounded test samples.',
	input: record, output: record, contribution: null, participation: ['provide'],
	cardinality: 'single', selection: 'project', classes: ['wasm'],
	budget: { maxInputBytes: 1024, maxOutputBytes: 1024, timeoutMs: 1000 },
	permissions: [], fallback: 'rejectInvocation', preparation: 'prepare', retirement: 'cancel',
	defaultImplementation: null
} as const;

export default defineExtension({
	id: owner, name: 'Wasm fixture', version: '1.0.0', publishes: [bulk, structured],
	contributes: [
		{ id: 'bulk', contract: 'studio.wasm.bulk', major: 1, kind: 'provide', execution: 'wasm', wasm: 'bulk.wasm' },
		{ id: 'record', contract: 'studio.wasm.record', major: 1, kind: 'provide', execution: 'wasm', wasm: 'record.wasm' }
	]
});
