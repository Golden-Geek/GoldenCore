import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { copyFile, mkdir, writeFile } from 'node:fs/promises';
import path from 'node:path';

const [executable, directory] = process.argv.slice(2);
assert(executable && directory, 'Usage: node prepare.mjs EXECUTABLE AUTHOR_DIRECTORY');
const manifest = JSON.parse(execFileSync(path.resolve(executable), ['--describe'], { encoding: 'utf8' }));
const entry = manifest.variants[0].path;
assert.match(entry, /^payload\/audit(?:\.exe)?$/);
await mkdir(directory);
await mkdir(path.join(directory, 'payload'));
await copyFile(executable, path.join(directory, entry));
await copyFile(new URL('./reference.txt', import.meta.url), path.join(directory, 'payload/reference.txt'));
await writeFile(path.join(directory, 'extension.ts'),
	`import { defineExtension } from '@golden/sdk';\nexport default defineExtension(${JSON.stringify(manifest, null, 2)});\n`,
	{ flag: 'wx' });
