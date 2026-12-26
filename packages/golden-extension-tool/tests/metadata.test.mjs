import assert from 'node:assert/strict';
import { resolve } from 'node:path';
import test from 'node:test';
import { extractMetadata } from '../metadata.mjs';

const root = resolve(import.meta.dirname);
function declaration(count) {
	const members = Array(count).fill('0').join(',');
	return extractMetadata(root, resolve(root, 'extension.ts'), [
		"import { defineExtension } from '@golden/sdk';",
		'export default defineExtension({ sample: [' + members + '] });'
	].join('\n'));
}

test('static metadata can hold a larger declaration and still has a finite value budget', () => {
	assert.equal(declaration(20_000).manifest.sample.length, 20_000);
	assert.throws(() => declaration(40_000), /Metadata exceeds its declaration budget/);
});
