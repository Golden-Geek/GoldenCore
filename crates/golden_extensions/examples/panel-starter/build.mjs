import { copyFile } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';
import { build } from 'vite';

await build({
	configFile: false,
	root: fileURLToPath(new URL('.', import.meta.url)),
	base: './',
	build: {
		rollupOptions: { output: { entryFileNames: 'assets/panel.js' } }
	}
});
await copyFile(
	new URL('extension.json', import.meta.url),
	new URL('dist/extension.json', import.meta.url)
);
