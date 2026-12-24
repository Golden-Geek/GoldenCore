import { defineExtension, schema } from '@golden/sdk';

const owner = 'studio.arithmetic';
const key = 'studio.arithmetic.transform@1';
const service = 'studio.arithmetic.calculator@1';
const value = schema.integer(-100, 100);
const result = schema.integer(-200, 200);
const budget = { maxInputBytes: 256, maxOutputBytes: 512, timeoutMs: 1000 };

export default defineExtension({
	id: owner,
	name: 'Arithmetic',
	version: '1.0.0',
	permissions: [{ kind: 'service', scope: 'calculate', required: true }],
	publishes: [{
		owner, key, minor: 0, documentation: 'Transform one integer.',
		input: schema.document(value), output: schema.document(result), contribution: null,
		participation: ['provide'], cardinality: 'single', selection: 'none', classes: ['quickJs'],
		permissions: [], budget, defaultImplementation: null, fallback: 'rejectInvocation',
		preparation: 'prepare', retirement: 'cancel'
	}],
	usesServices: [{ owner, key: service, methods: ['calculate'] }],
	publishesServices: [{
		owner, key: service, minor: 0, effect: 'readOnly', cancellation: 'cancel',
		methods: [{
			id: 'calculate', handler: 'calculate', scope: 'calculate', budget,
			input: schema.document(schema.record([
				schema.field('route', schema.string(80)), schema.field('value', value)
			])),
			output: schema.document(schema.record([
				schema.field('candidates', schema.list(schema.string(80), 4)),
				schema.field('result', result, false),
				schema.field('error', schema.string(64), false)
			]))
		}]
	}],
	activate(ctx) {
		ctx.services.bind('calculate', async ({ route, value }, { features }) => {
			const candidates = [...features.candidates(key)];
			if (!route) return { candidates };
			try {
				return { candidates, result: await features.invoke(key, value, route) };
			} catch (error) {
				if (error && typeof error === 'object' && 'code' in error && typeof error.code === 'string') {
					return { candidates, error: error.code };
				}
				throw error;
			}
		});
	}
});
