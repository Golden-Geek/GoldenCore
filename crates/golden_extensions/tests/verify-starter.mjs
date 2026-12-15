import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdir, readFile, readdir, stat, writeFile } from 'node:fs/promises';
import path from 'node:path';

const [bundle, repeat, fixture, output] = process.argv.slice(2).map((arg) => path.resolve(arg));
assert.ok(bundle && repeat && fixture && output, 'Pass two tool bundles, the Level host and a new evidence directory');
await mkdir(output);
const find = (name) => path.join(output, name);
const node = path.join(bundle, 'bin', process.platform === 'win32' ? 'node.exe' : 'node');
const cli = path.join(bundle, 'node_modules/@golden/extension-tool/cli.mjs');
const sha = (bytes) => createHash('sha256').update(bytes).digest('hex');
const env = { ...process.env, PATH: process.platform === 'win32' ? path.join(process.env.SystemRoot, 'System32') : '/usr/bin:/bin' };
for (const name of ['NODE_OPTIONS', 'NODE_PATH', 'GOLDEN_EXTENSION_ARCHIVE', 'GOLDEN_EXTENSION_TEST', 'GOLDEN_EXTENSION_SDK_ARCHIVE']) {
	delete env[name];
}

function run(bin, args, expected = 0) {
	const command = spawnSync(bin, args, { cwd: output, env, windowsHide: true, encoding: 'utf8' });
	assert.ifError(command.error);
	assert.equal(command.status, expected, [bin, ...args, command.stdout, command.stderr].join('\n'));
	return command;
}

function call(args, code = 0) {
	const result = run(node, [cli, ...args, '--json'], code);
	return JSON.parse(result.stdout || result.stderr);
}

const manifest = await readFile(path.join(bundle, 'SHA256SUMS'), 'utf8');
assert.equal(await readFile(path.join(repeat, 'SHA256SUMS'), 'utf8'), manifest);
for (const line of manifest.trimEnd().split('\n')) {
	const [digest, relative] = line.split('  ');
	for (const kit of [bundle, repeat]) {
		assert.equal(sha(await readFile(path.join(kit, relative))), digest, relative);
		assert.equal((await stat(path.join(kit, relative))).mtime.toISOString(), '2000-01-01T00:00:00.000Z');
	}
}
const toolchain = JSON.parse(await readFile(path.join(bundle, 'toolchain.json'), 'utf8'));
assert.equal(toolchain.bundledNode, true);
assert.equal(run(node, ['--version']).stdout.trim(), 'v' + toolchain.node);
assert.match(run(node, [cli, '--help']).stdout, /golden_extension create/);

const host = find('host.json');
run(fixture, ['--export-extension-host', host]);
const level = find('level');
const peer = find('different depth/second level');
const command = find('command');
await mkdir(command);
await mkdir(path.dirname(peer));
const levelOptions = ['--id', 'studio.levels', '--host', host, '--starter', 'level'];
const created = call(['create', level, ...levelOptions]);
assert.equal(created.starter, 'level');
assert.equal(call(['create', command, '--id', 'studio.greeting', '--host', host]).starter, 'command');
assert.equal(call(['create', peer, ...levelOptions]).hostDigest, created.hostDigest);
for (const project of [level, peer, command]) {
	assert.deepEqual((await readdir(project)).sort(),
		['.gitignore', 'README.md', 'assets', 'extension.ts', 'host-sdk', 'package-lock.json', 'package.json', 'tests', 'vendor']);
	assert.deepEqual(await readFile(path.join(project, 'host-sdk/sdk.json')), await readFile(host));
	const lock = JSON.parse(await readFile(path.join(project, 'package-lock.json'), 'utf8'));
	const sdk = lock.packages['node_modules/@golden/sdk'];
	assert.equal(sdk.integrity, 'sha512-' + createHash('sha512')
		.update(await readFile(path.join(project, sdk.resolved.slice('file:'.length)))).digest('base64'));
}
assert.deepEqual(await readFile(path.join(level, 'extension.ts')), await readFile(path.join(peer, 'extension.ts')));
const preserved = await readFile(path.join(level, 'extension.ts'));
assert.equal(call(['create', level, ...levelOptions], 2).diagnostics[0].code, 'conflict');
assert.deepEqual(await readFile(path.join(level, 'extension.ts')), preserved);
const badId = find('rejected-id');
assert.equal(call(['create', badId, '--id', 'golden.protected', '--host', host], 2).diagnostics[0].code, 'conflict');
await assert.rejects(stat(badId), { code: 'ENOENT' });

const test = (project, code = 0) => call(['test', project, '--host', path.join(project, 'host-sdk/sdk.json')], code);
const greeting = test(command);
assert.deepEqual(greeting.authorTest.tests[0].actual, { message: 'Hello, reader' });
assert.deepEqual(greeting.inspection.manifest.authoredTypes[0].fields[0].definition.default, { Str: 'World' });
assert.equal(greeting.compatibility.featureProviders[0].key, 'studio.greeting.greet@1');
const levelReport = test(level);
assert.equal(levelReport.authorTest.clock, '2000-01-01T00:00:00Z');
assert.deepEqual(levelReport.authorTest.tests[0].actual, { value: 6 });
assert.equal(levelReport.preparation, 'unverified');
assert.ok(!(await readdir(level)).some((file) => file.endsWith('.golden-extension')));

const release = find('level.golden-extension');
const pack = (project, target) => call(['pack', project, '--host', host, '--out', target]);
const first = pack(level, release);
const alternate = find('second.golden-extension');
assert.equal(pack(peer, alternate).inspection.digest, first.inspection.digest);
assert.deepEqual(await readFile(alternate), await readFile(release));
assert.equal(levelReport.authorTest.digest, first.inspection.digest);
assert.equal(call(['validate', release, '--host', host]).compatibility.compatible, true);

const clock = find('clock');
call(['create', clock, ...levelOptions]);
const clockEntry = path.join(clock, 'extension.ts');
const dateSource = preserved.toString().replace('({ value: value * 2 })', `({
    value: Date.now() === 946684800000 && new Date().toISOString() === "2000-01-01T00:00:00.000Z"
      ? value * 2 : -1
  })`);
await writeFile(clockEntry, dateSource);
assert.deepEqual(test(clock).authorTest.tests[0].actual, { value: 6 });
assert.deepEqual(test(clock).authorTest.tests[0].actual, { value: 6 });

const cases = path.join(clock, 'tests/cases.json');
const expected = JSON.parse(await readFile(cases, 'utf8'));
expected[0].expect = { value: 7 };
await writeFile(cases, JSON.stringify(expected));
const mismatch = test(clock, 2).diagnostics[0];
assert.equal(mismatch.code, 'rejected');
assert.equal(mismatch.declaration, 'double-three');
assert.match(mismatch.message, /expected .*7.* received .*6/);
await writeFile(clockEntry, preserved.toString().replace('({ value: value * 2 })', '{ while (true) {} }'));
const timeout = test(clock, 2).diagnostics[0];
assert.equal(timeout.code, 'timeout');
assert.equal(timeout.phase, 'invoke');
await writeFile(clockEntry, 'throw new Error("only run on explicit test");\n' + preserved);
assert.equal(call(['inspect', clock, '--host', host]).structure, 'valid');
assert.equal(test(clock, 2).diagnostics[0].phase, 'prepare');

await writeFile(find('verification.json'), JSON.stringify({
	toolchain, identicalPayloadFiles: manifest.trimEnd().split('\n').length,
	level: first.inspection.digest, command: greeting.inspection.digest, compiledLevel: release,
	fixedClock: levelReport.authorTest.clock
}, null, 2) + '\n');
console.log('Verified repeatable portable tools, both starters and bounded author tests outside the checkouts.');
