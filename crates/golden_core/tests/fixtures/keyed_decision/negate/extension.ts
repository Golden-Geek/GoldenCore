import { defineExtension, schema, type Diagnostic } from '@golden/sdk';

const owner = 'studio.negate';
const service = 'studio.negate.probe@1';

export default defineExtension({
	id: owner,
	name: 'Negate',
	version: '1.0.0',
	dependencies: [{
		id: 'studio.arithmetic', range: '^1.0.0',
		source: { kind: 'git', url: 'https://code.example.org/studio/Arithmetic.git' }
	}],
	requires: [{ owner: 'studio.arithmetic', id: 'studio.arithmetic.transform', major: 1, minMinor: 0 }],
	contributes: [{
		id: 'apply', contract: 'studio.arithmetic.transform', major: 1, kind: 'provide', handler: 'negate',
		data: { label: 'Negate' }
	}],
	permissions: [{ kind: 'service', scope: 'probe', required: true }],
	usesServices: [{ owner, key: service, methods: ['reenter'] }],
	publishesServices: [{
		owner, key: service, minor: 0, effect: 'readOnly', cancellation: 'cancel',
		methods: [{
			id: 'reenter', handler: 'reenter', scope: 'probe',
			input: schema.document(schema.integer(-100, 100)), output: schema.document(schema.string(128)),
			budget: { maxInputBytes: 64, maxOutputBytes: 256, timeoutMs: 1000 }
		}]
	}],
	activate(ctx) {
		ctx.features.bind('negate', (value) => -value);
		ctx.services.bind('reenter', async (value, { features }) => {
			try {
				await features.invoke('studio.arithmetic.transform@1', value, 'studio.negate:apply');
				return 'unexpected success';
			} catch (error) {
				const diagnostic = error as Diagnostic;
				if (diagnostic.code !== 'cycle') throw error;
				return diagnostic.details.dependencyChain.join('/');
			}
		});
	}
});
