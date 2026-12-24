import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { existsSync, mkdtempDisposableSync, readFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';

const [bundle, host, output] = process.argv.slice(2).map((arg) => path.resolve(arg));
const cli = path.join(bundle, 'node_modules/@golden/extension-tool/cli.mjs');
const env = { ...process.env };
for (const name of ['NODE_PATH', 'NODE_OPTIONS', 'GOLDEN_EXTENSION_ARCHIVE', 'GOLDEN_EXTENSION_TEST', 'GOLDEN_EXTENSION_SDK_ARCHIVE']) {
	delete env[name];
}

function run(args, expected = 0) {
	const proc = spawnSync(process.execPath, [cli, ...args, '--json'], {
		encoding: 'utf8', windowsHide: true, cwd: output, env
	});
	assert.ifError(proc.error);
	assert.equal(proc.status, expected, [args.join(' '), proc.stderr, proc.stdout].join('\n'));
	return JSON.parse(proc.stdout || proc.stderr);
}

function build(starter, id, dependency) {
	// No other author project exists while this package is being compiled.
	using project = mkdtempDisposableSync(path.join(tmpdir(), 'golden-' + starter + '-'));
	const archive = path.join(output, id + '.golden-extension');
	const target = ['--host', host];
	const options = dependency ? [...target, '--dependency', dependency.archive] : target;
	const created = run(['create', project.path, '--id', id, '--starter', starter, ...options]);
	assert.equal(created.starter, starter);
	const packed = run(['pack', project.path, '--out', archive, ...options]);
	assert.equal(packed.hostDigest, created.hostDigest);
	const digest = packed.inspection.digest;
	const deps = dependency ? [dependency.digest] : [];
	assert.deepEqual(packed.selectedDependencies.map(item => item.digest), deps);
	assert.equal(run(['validate', archive, ...options]).compatibility.compatible, true);
	if (starter === 'leaf' || starter === 'composite') {
		const { authorTest } = run(['test', project.path, ...options]);
		assert.equal(authorTest.digest, digest);
		assert.deepEqual(authorTest.tests.map(test => test.actual), starter === 'leaf' ? [6] : [4]);
	}
	if (starter !== 'leaf') {
		const sdk = path.join(output, id + '-sdk');
		if (dependency) {
			const rejected = run(['publisher-sdk', archive, sdk, ...target], 2);
			assert(rejected.compatibility.diagnostics.some(item =>
				item.blocking && item.diagnostic.code === 'dependency_missing'));
			assert(!existsSync(sdk));
		}
		const exported = run(['publisher-sdk', archive, sdk, ...options]);
		assert.equal(exported.digest, digest);
		assert.equal(exported.hostDigest, created.hostDigest);
		assert.deepEqual(exported.selectedDependencies.map(item => item.digest), deps);
		const signature = JSON.parse(readFileSync(path.join(sdk, 'publisher.json'), 'utf8'));
		assert.equal(signature.digest, digest);
		const key = id + { publisher: '.transform@1', composite: '.scale@1', consumer: '.calculator@1' }[starter];
		assert.deepEqual([...signature.contracts, ...signature.services].map(item => item.key), [key]);
		assert(readFileSync(path.join(sdk, 'contracts.d.ts'), 'utf8').includes(JSON.stringify(key)));
	}
	console.log(starter, id, digest);
	return { archive, digest };
}

const publisher = build('publisher', 'studio.math');
const composite = build('composite', 'studio.pipeline', publisher);
build('leaf', 'studio.scale', composite);
build('leaf', 'other.scale', composite);
build('consumer', 'studio.reader', publisher);
const invalid = path.join(output, 'bad');
const leaf = ['create', invalid, '--id', 'studio.bad', '--starter', 'leaf', '--host', host];
assert.equal(run(leaf, 2).diagnostics[0].code, 'invalid_payload');
assert.equal(run([...leaf, '--dependency', publisher.archive], 2).diagnostics[0].code, 'invalid_contract');
assert(!existsSync(invalid));
