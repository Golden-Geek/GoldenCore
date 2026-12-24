import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdir, readFile, readdir, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { chromium } from 'playwright-core';

const [cli, fixture, output] = process.argv.slice(2).map((arg) => path.resolve(arg));
assert.ok(cli && fixture && output, 'Pass the external CLI, Level fixture and a new evidence directory');
await mkdir(output);
const target = (file) => path.join(output, file);
const host = target('host.json');
const spec = await readFile(new URL('./fixtures/extension.ts', import.meta.url), 'utf8');

const env = { ...process.env, PATH: path.dirname(process.execPath) };
function run(bin, args, expected = 0) {
	const command = spawnSync(bin, args, { cwd: output, env, windowsHide: true, encoding: 'utf8' });
	assert.ifError(command.error);
	assert.equal(command.status, expected, [bin, ...args, command.stdout, command.stderr].join('\n'));
	return command;
}

function command(args, status = 0) {
	const result = run(process.execPath, [cli, ...args, '--json'], status);
	return JSON.parse(result.stdout || result.stderr);
}

async function project(name, files) {
	const directory = target(name);
	await mkdir(directory, { recursive: true });
	for (const [file, contents] of Object.entries(files)) {
		const destination = path.join(directory, file);
		await mkdir(path.dirname(destination), { recursive: true });
		await writeFile(destination, contents);
	}
	return directory;
}

async function invalid(name, source, code, message, line) {
	const directory = await project('invalid/' + name, { 'extension.ts': source });
	const rejected = command(['pack', directory, '--out', packed, '--host', host], 2);
	const issue = rejected.diagnostics.find((item) => item.code === code && message.test(item.message));
	assert.ok(issue, JSON.stringify(rejected));
	assert.equal(issue.details.source.file, 'extension.ts');
	assert.equal(issue.details.source.line, line);
	assert.ok(issue.details.source.column > 0);
	assert.ok(issue.details.recovery);
	assert.deepEqual(await readFile(packed), firstBytes);
	await writeFile(target(name + '.json'), JSON.stringify(rejected, null, 2));
}

// Reads individual stored entries only for test assertions. Validation and packing use the Rust reader.
function payload(archive, wanted) {
	for (let offset = 0; archive.readUInt32LE(offset) === 0x04034b50;) {
		const size = archive.readUInt32LE(offset + 18);
		const nameSize = archive.readUInt16LE(offset + 26);
		const extra = archive.readUInt16LE(offset + 28);
		const nameStart = offset + 30;
		const dataStart = nameStart + nameSize + extra;
		if (archive.subarray(nameStart, nameStart + nameSize).toString() === wanted) {
			return archive.subarray(dataStart, dataStart + size);
		}
		offset = dataStart + size;
	}
	assert.fail('Missing archive entry ' + wanted);
}

assert.match(run(process.execPath, [cli, '--help']).stdout, /golden_extension pack PROJECT/);
run(fixture, ['--export-extension-host', host]);
const levelA = await project('one', { 'extension.ts': spec });
const levelB = await project('independent/deeper/two', { 'extension.ts': spec });
const packed = target('level.golden-extension');
const first = command(['pack', levelA, '--host', host, '--out', packed]);
const firstBytes = await readFile(packed);
const secondPath = target('level-repeat.golden-extension');
assert.deepEqual(command(['pack', levelB, '--host', host, '--out', secondPath]), first);
assert.deepEqual(await readFile(secondPath), firstBytes);
assert.equal(first.inspection.digest, createHash('sha256').update(firstBytes).digest('hex'));
assert.equal(first.inspection.manifest.files[0].sha256,
	createHash('sha256').update(payload(firstBytes, 'behavior.js')).digest('hex'));
assert.equal(first.build.typecheck, 'valid');
assert.equal(first.compatibility.compatible, true);
assert.equal(first.preparation, 'unverified');
assert.deepEqual(first.inspection.manifest.requires, [{ id: 'fixture.level.transform', major: 1, minMinor: 0, owner: null }]);
assert.deepEqual(first.inspection.manifest.contributes.map(({ id, contract, major, kind, handler }) =>
	({ id, contract, major, kind, handler })), [{ id: 'double', contract: 'fixture.level.transform', major: 1, kind: 'provide', handler: 'double' }]);
assert.doesNotMatch(payload(firstBytes, 'behavior.js').toString(), /studio\.levels|esbuild|node_modules/);
assert.deepEqual(command(['inspect', levelA, '--host', host]), first);
const validated = command(['validate', packed, '--host', host]);
assert.deepEqual(validated.inspection, first.inspection);
assert.equal(command(['validate', packed]).compatibility, null);

const constrained = JSON.parse(await readFile(host, 'utf8'));
constrained.archiveLimits.maxArchiveBytes = 1;
const smallHost = target('small-host.json');
await writeFile(smallHost, JSON.stringify(constrained));
for (const input of [levelA, packed]) {
	const report = command(['inspect', input, '--host', smallHost]);
	assert.equal(report.structure, 'valid');
	assert.equal(report.compatibility.compatible, false);
	assert.equal(report.preparation, 'unverified');
	assert.ok(report.compatibility.diagnostics.some(({ diagnostic }) => diagnostic.code === 'unsupported'));
	assert.deepEqual(command(['validate', input, '--host', smallHost], 2), report);
}

await invalid('handler', spec.replace('bind("double"', 'bind("typo"'), 'invalid_payload', /TS2345.*typo/s, 16);
await invalid('return', spec.replace('value * 2', 'String(value)'), 'invalid_payload', /TS2322.*string/s, 16);
await invalid('syntax', spec.replace('value * 2', 'value *'), 'invalid_payload', /Expression expected/, 16);
await invalid('environment', spec.replace('"Levels"', 'process.env.NAME'), 'invalid_package', /static/, 5);
await invalid('call', spec.replace('"Levels"', 'String("Levels")'), 'invalid_package', /static/, 5);
await invalid('key', spec.replace('name: "Levels"', '["name"]: "Levels"'), 'invalid_package', /literal names/, 5);
await invalid('cycle', 'const a = b;\nconst b = a;\n' + spec.replace('"Levels"', 'a'), 'cycle', /cycle/, 2);
await invalid('computed-import', spec.replace('ctx.features.bind', 'void import(String("unknown")); ctx.features.bind'),
	'invalid_payload', /paths must be static/, 16);
await invalid('unresolved-import', 'import "./unavailable.js";\n' + spec, 'invalid_payload', /Could not resolve/, 1);
const imported = await project('invalid/imported', {
	'extension.ts': 'import { name } from "./effect";\n' + spec.replace('"Levels"', 'name'),
	'effect.ts': 'throw new Error("metadata inspection must never load this code");\nexport const name = "Levels";'
});
const undeclared = command(['inspect', imported, '--host', host], 2).diagnostics[0];
assert.equal(undeclared.code, 'invalid_package');
assert.equal(undeclared.details.source.line, 6);
assert.match(undeclared.message, /local initialized const/);
const inspected = await project('inspection', {
	'extension.ts': 'import "./tripwire";\n' + spec,
	'tripwire.ts': 'throw new Error("inspect, validate and pack must never execute this module");',
	'package.json': JSON.stringify({ scripts: {
		build: 'node -e "require(\'node:fs\').writeFileSync(\'build-ran\', \'\')"'
	} })
});
assert.equal(command(['inspect', inspected, '--host', host]).structure, 'valid');
const tripwireArchive = target('tripwire.golden-extension');
command(['pack', inspected, '--host', host, '--out', tripwireArchive]);
assert.match(payload(await readFile(tripwireArchive), 'behavior.js').toString(), /must never execute/);
assert.equal(command(['validate', tripwireArchive, '--host', host]).preparation, 'unverified');
assert.ok(!(await readdir(inspected)).includes('build-ran'));

const publisherSource = `import { defineExtension as define, schema as s } from "@golden/sdk";
const id = "studio.portable";
const dto = s.document(s.record([s.field("value", s.number(-2, 20))]));
const feature = {
  owner: id, key: "studio.portable.mix@1", minor: 2, documentation: "Mix levels.",
  input: dto, output: dto, contribution: s.document(s.record([s.field("preset", s.string(24))])),
  participation: ["provide"], cardinality: "single",
  selection: "project", classes: ["quickJs"], budget: { maxInputBytes: 64, maxOutputBytes: 64, timeoutMs: 200 },
  permissions: [], defaultImplementation: "studio.portable:original", fallback: "rejectInvocation",
  preparation: "prepare", retirement: "cancel"
} as const;
export default define({
  id, name: "Portable", version: "1.0.0", publishes: [feature],
  contributes: [{ id: "original", contract: "studio.portable.mix", major: 1, kind: "provide", handler: "original", data: { preset: "basic" } }],
  activate(ctx) { ctx.features.bind("original", ({ value }) => ({ value })); },
  assets: ["assets/guide.txt"],
  ui: [{ entry: "view.ts", path: "ui/view.js" }]
});`;
const publisherFiles = {
	'extension.ts': publisherSource,
	'assets/guide.txt': 'A declared asset.\n',
	'assets/ignored.txt': 'This file is intentionally outside the package.\n',
	'view.ts': 'import { title } from "./display";\ndocument.querySelector("main")!.textContent = title;',
	'display.ts': 'export const title: string = "Independent Golden browser bundle";'
};
const pub = await project('publisher', publisherFiles);
const copies = await project('independent/deeper/publisher', publisherFiles);
const publisherArchive = target('publisher.golden-extension');
const publisherReport = command(['pack', pub, '--host', host, '--out', publisherArchive, '--debug']);
const publisherBytes = await readFile(publisherArchive);
const debugRepeat = target('publisher-repeat.golden-extension');
assert.deepEqual(command(['pack', copies, '--host', host, '--out', debugRepeat, '--debug']), publisherReport);
assert.deepEqual(await readFile(debugRepeat), publisherBytes);
assert.deepEqual(publisherReport.inspection.manifest.files.map(({ path }) => path),
	['assets/guide.txt', 'behavior.js', 'behavior.js.map', 'ui/view.js', 'ui/view.js.map']);
assert.deepEqual(publisherReport.inspection.manifest.contributes[0].data, { preset: 'basic' });
assert.equal(payload(publisherBytes, 'assets/guide.txt').toString(), publisherFiles['assets/guide.txt']);
assert.doesNotMatch(payload(publisherBytes, 'behavior.js').toString(), /querySelector|Independent Golden browser bundle/);
const map = JSON.parse(payload(publisherBytes, 'behavior.js.map'));
assert.ok(map.sources.includes('extension.ts'));
assert.ok(map.sourcesContent.includes(publisherSource));
assert.ok(map.sources.every((file) => !path.isAbsolute(file) && !file.includes('..')));
const sdk = target('publisher-sdk');
assert.equal(command(['publisher-sdk', publisherArchive, sdk]).digest, publisherReport.inspection.digest);
assert.equal(JSON.parse(await readFile(path.join(sdk, 'publisher.json'), 'utf8')).contracts[0].input.root.fields[0].schema.min, -2);

const browser = await chromium.launch({ headless: true });
try {
	const page = await browser.newPage();
	const errors = [];
	page.on('pageerror', (error) => errors.push(error.message));
	await page.setContent('<main></main>');
	await page.addScriptTag({ content: payload(publisherBytes, 'ui/view.js').toString(), type: 'module' });
	await page.getByText('Independent Golden browser bundle', { exact: true }).waitFor({ timeout: 5000 });
	assert.deepEqual(errors, []);
} finally {
	await browser.close();
}

const consumerSource = spec
	.replace('fixture.level.transform', 'studio.portable.mix')
	.replace('minMinor: 0', 'minMinor: 2, owner: "studio.portable"')
	.replace('fixture.level.transform', 'studio.portable.mix')
	.replace('handler: "double"', 'handler: "double", data: { preset: "double" }');
const withDependency = (extra) => consumerSource.replace('permissions: [],',
	'permissions: [], dependencies: [{ id: "studio.portable", range: "^1"' + extra + ' }],');
const incomplete = await project('consumer-no-data', {
	'extension.ts': withDependency('').replace(', data: { preset: "double" }', '')
});
const rejected = command(['validate', incomplete, '--host', host, '--dependency', publisherArchive], 2);
assert.ok(rejected.compatibility.diagnostics.some(({ blocking, diagnostic }) =>
	blocking && diagnostic.code === 'invalid_payload' && diagnostic.details.path === '/contributes/double/data'));
const consumer = await project('consumer', { 'extension.ts': withDependency('') });
const peer = command(['validate', consumer, '--host', host, '--dependency', publisherArchive]);
assert.equal(peer.compatibility.compatible, true);
assert.deepEqual(peer.inspection.manifest.dependencies[0].source, { kind: 'official' });
for (const source of [{ kind: 'official' }, { kind: 'git', url: 'https://code.example.org/studio/Portable' }]) {
	const root = await project('consumer-' + source.kind, {
		'extension.ts': withDependency(', source: ' + JSON.stringify(source))
	});
	const archive = target(source.kind + '.golden-extension');
	const built = command(['pack', root, '--host', host, '--dependency', publisherArchive, '--out', archive]);
	assert.equal(built.build.typecheck, 'valid');
	assert.deepEqual(command(['inspect', archive]).inspection.manifest.dependencies[0].source, source);
	if (source.kind === 'official') assert.equal(built.inspection.digest, peer.inspection.digest);
}
for (const [name, text] of [['missing', consumerSource], ['optional', withDependency(', optional: true')]]) {
	const root = await project('consumer-' + name, { 'extension.ts': text });
	const rejected = command(['validate', root, '--host', host, '--dependency', publisherArchive], 2);
	assert.ok(rejected.diagnostics.some(issue => issue.code === 'invalid_package' && /dependency/.test(issue.message)));
}
assert.deepEqual(peer.selectedDependencies, [{ id: 'studio.portable', version: '1.0.0', digest: publisherReport.inspection.digest }]);
assert.deepEqual(peer.compatibility.featureProviders, [{
	key: 'studio.portable.mix@1', owner: 'studio.portable', minor: 2, defaultImplementation: 'studio.portable:original'
}]);
assert.ok(!(await readdir(levelA)).includes('manifest.json'));
await writeFile(target('verification.json'), JSON.stringify({
	level: validated.inspection.digest, publisher: publisherReport.inspection.digest, levelArchive: packed,
	preparation: validated.preparation, browser: 'Chromium', packagesRepeated: 2
}, null, 2) + '\n');
console.log('Verified public author CLI, static diagnostics, repeatable archives and isolated Chromium bundle.');
