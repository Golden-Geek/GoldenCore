import { defineExtension } from '@golden/sdk';

export default defineExtension({
	id: 'studio.levels',
	name: 'Levels',
	version: '1.0.0',
	requires: [{ id: 'fixture.level.transform', major: 1, minMinor: 0 }],
	authoredTypes: [
		{
			id: 'studio.levels:controls',
			schema: 1,
			label: 'Level Controls',
			help: '',
			fields: [
				{
					id: 'settings',
					label: 'Settings',
					help: '',
					required: true,
					definition: {
						kind: 'folder',
						canBeDisabled: false,
						fields: [
							{
								id: 'gain',
								label: 'Gain',
								help: '',
								required: true,
								definition: {
									kind: 'parameter',
									default: { Float: 3 },
									constraints: { range: { kind: 'uniform', min: 0, max: 10 }, policy: 'Reject' }
								}
							},
							{
								id: 'soft_clip',
								label: 'Soft Clip',
								help: '',
								required: true,
								definition: {
									kind: 'parameter',
									default: { Bool: false },
									constraints: { policy: 'Reject' }
								}
							}
						]
					}
				}
			]
		}
	],
	contributes: [
		{
			id: 'double',
			contract: 'fixture.level.transform',
			major: 1,
			kind: 'provide',
			handler: 'double'
		}
	],
	activate(ctx) {
		ctx.features.bind('double', ({ value }) => ({ value: value * 2 }));
	}
});
