import { defineExtension } from '@golden/sdk';

export default defineExtension({
	id: 'studio.double',
	name: 'Double',
	version: '1.0.0',
	dependencies: [{ id: 'studio.arithmetic', range: '^1.0.0' }],
	requires: [{ owner: 'studio.arithmetic', id: 'studio.arithmetic.transform', major: 1, minMinor: 0 }],
	contributes: [{
		id: 'apply', contract: 'studio.arithmetic.transform', major: 1, kind: 'provide', handler: 'double',
		data: { label: 'Double' }
	}],
	activate(ctx) {
		ctx.features.bind('double', (value) => value * 2);
	}
});
