import { defineExtension } from '@golden/sdk';

export default defineExtension({
	id: 'studio.color-surface',
	name: 'Color Surface',
	version: '1.0.0',
	permissions: [
		{ kind: 'nativeHelper', scope: 'windows-x64', required: true },
		{ kind: 'gpu', scope: 'video-frames', required: false },
		{ kind: 'sharedStream', scope: 'video-frames', required: false },
		{ kind: 'externalHandle', scope: 'video-frames', required: false }
	],
	variants: [{
		id: 'windows-x64', os: 'windows', arch: 'x86_64', execution: 'nativeHelper',
		path: 'payload/color-surface.exe'
	}]
});
