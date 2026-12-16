import { defineExtension } from '@golden/sdk';

export default defineExtension({
	id: 'studio.views',
	name: 'Isolated views',
	version: '1.0.0',
	permissions: [
		{ kind: 'projectRead', scope: 'meter', required: true },
		{ kind: 'command', scope: 'meter', required: false },
		{ kind: 'projectWrite', scope: 'meter', required: false }
	],
	authoredTypes: [
		{
			id: 'studio.views:level',
			schema: 1,
			label: 'View Level',
			help: '',
			fields: [
				{
					id: 'gain',
					label: 'Gain',
					help: '',
					required: true,
					definition: {
						kind: 'parameter',
						default: { Float: 3 },
						constraints: { policy: 'Reject' }
					}
				},
				{
					id: 'internal',
					label: 'Internal',
					help: '',
					required: true,
					definition: { kind: 'parameter', default: { Int: 99 }, constraints: { policy: 'Reject' } }
				}
			]
		}
	],
	ui: [{ entry: 'meter.ts', path: 'ui/meter.js' }],
	views: [
		{
			id: 'meter',
			label: 'Level Meter',
			target: 'studio.views:level',
			module: 'ui/meter.js',
			surface: 'viewport',
			fields: ['gain'],
			edits: [{ tool: 'position', field: 'gain', axis: 'x', min: 0, max: 10 }]
		}
	]
});
