import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { cp, mkdir, readFile, readdir, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const [archiveBin, hostBin, output] = process.argv.slice(2).map((arg) => path.resolve(arg));
assert.ok(archiveBin && hostBin && output, 'Pass the archive backend, Level host and a new evidence directory');

const golden = fileURLToPath(new URL('../../../', import.meta.url));
const ts = path.join(golden, 'node_modules/typescript/bin/tsc');
const fixtures = fileURLToPath(new URL('./fixtures/', import.meta.url));
const palette = path.join(golden, 'crates/golden_core/tests/fixtures/published_palette');
await mkdir(output);
const preferences = path.join(output, 'preferences');
await mkdir(preferences);

function run(bin, args, { input, status = 0, environment = {} } = {}) {
	const command = spawnSync(bin, args, {
		cwd: output,
		encoding: 'utf8',
		env: { ...process.env, ...environment, APPDATA: preferences, LOCALAPPDATA: preferences, XDG_CONFIG_HOME: preferences },
		input,
		windowsHide: true
	});
	assert.ifError(command.error);
	assert.equal(command.status, status, [bin, ...args, command.stdout, command.stderr].join('\n'));
	return command;
}

function archive(args, options) {
	const result = run(archiveBin, args, options);
	return JSON.parse(result.stdout || result.stderr);
}

const readJson = async (file) => JSON.parse(await readFile(file, 'utf8'));
const sha = (bytes) => createHash('sha256').update(bytes).digest('hex');
function frame(manifest, files) {
	const header = { manifest, files: files.map(([file, bytes]) => ({ path: file, bytes: bytes.length })) };
	return Buffer.concat([Buffer.from(JSON.stringify(header) + '\n'), ...files.map(([, bytes]) => bytes)]);
}

run(hostBin, ['--export-extension-host', 'host.json']);
run(hostBin, ['--export-extension-sdk', 'host-sdk']);
assert.deepEqual(await readdir(preferences), []);
const host = await readFile(path.join(output, 'host.json'));
assert.deepEqual(host, await readFile(path.join(output, 'host-sdk/sdk.json')));
assert.equal(archive(['host-sdk', 'host.json', 'offline-sdk']).hostDigest, sha(host));
const sdkFiles = ['REFERENCE.md', 'contracts.d.ts', 'examples.json', 'sdk.json'];
for (const file of sdkFiles) {
	assert.deepEqual(
		await readFile(path.join(output, 'host-sdk', file)),
		await readFile(path.join(output, 'offline-sdk', file))
	);
}
assert.ok(archive(['host-sdk', 'host.json', 'offline-sdk'], { status: 2 }).diagnostic);
assert.deepEqual((await readdir(path.join(output, 'offline-sdk'))).sort(), sdkFiles);

const level = await readJson(path.join(fixtures, 'level-package/manifest.json'));
const source = await readFile(path.join(fixtures, 'level-package/behavior.js'));
const input = frame(level, [['behavior.js', source]]);
const frozen = (await readFile(path.join(fixtures, 'level-package/archive.sha256'), 'utf8')).trim();
const reported = archive(['pack', 'levels.golden-extension', '--host', 'host.json'], { input });
assert.equal(reported.structure, 'valid');
assert.equal(reported.compatibility.compatible, true);
assert.equal(reported.hostDigest, sha(host));
assert.equal(reported.inspection.digest, frozen);
assert.equal(sha(await readFile(path.join(output, 'levels.golden-extension'))), frozen);
await mkdir(path.join(output, 'second'));
archive(['pack', 'second/levels.golden-extension', '--host', 'host.json'], { input });
assert.deepEqual(await readFile(path.join(output, 'second/levels.golden-extension')), await readFile(path.join(output, 'levels.golden-extension')));
for (const malformed of [
	input.subarray(0, -1),
	Buffer.concat([input, Buffer.from('extra')]),
	frame(level, [['../behavior.js', source]]),
	frame(level, [['behavior.js', source], ['Behavior.js', source]])
]) {
	assert.ok(archive(['pack', 'levels.golden-extension'], { input: malformed, status: 2 }).diagnostic);
	assert.equal(sha(await readFile(path.join(output, 'levels.golden-extension'))), frozen);
}

const unavailable = { ...level, requires: [{ ...level.requires[0], minMinor: 99 }] };
const invalidCompatibility = archive(['pack', 'levels.golden-extension', '--host', 'host.json'], {
	input: frame(unavailable, [['behavior.js', source]]),
	status: 2
});
assert.equal(invalidCompatibility.compatibility.compatible, false);
assert.equal(sha(await readFile(path.join(output, 'levels.golden-extension'))), frozen);
archive(['pack', 'other-host.golden-extension'], { input: frame(unavailable, [['behavior.js', source]]) });
const inspected = archive(['inspect', 'other-host.golden-extension', '--host', 'host.json']);
assert.equal(inspected.structure, 'valid');
assert.equal(inspected.compatibility.compatible, false);
assert.equal(inspected.preparation, 'unverified');
assert.deepEqual(archive(['validate', 'other-host.golden-extension', '--host', 'host.json'], { status: 2 }), inspected);

const feature = await readJson(path.join(palette, 'publisher.json'));
const service = await readJson(path.join(palette, 'service.json'));
const publisher = { ...feature, publishesServices: service.publishesServices };
const mustNotRun = Buffer.from('throw new Error("archive metadata operations must never execute behavior");\n');
const published = archive(['pack', 'palette.golden-extension'], { input: frame(publisher, [['behavior.js', mustNotRun]]) });
assert.equal(archive(['inspect', 'palette.golden-extension']).inspection.digest, published.inspection.digest);
assert.equal(archive(['validate', 'palette.golden-extension']).inspection.digest, published.inspection.digest);
assert.equal(archive(['publisher-sdk', 'palette.golden-extension', 'palette-sdk']).digest, published.inspection.digest);
const description = await readJson(path.join(output, 'palette-sdk/publisher.json'));
assert.deepEqual(Object.keys(description).sort(), ['contracts', 'digest', 'name', 'package', 'sdkAbi', 'services', 'version']);
assert.equal(description.contracts[0].key, 'studio.palette.mix@1');
assert.equal(description.services[0].key, 'studio.palette.lookup@1');
assert.deepEqual(archive(['validate', 'levels.golden-extension', '--host', 'host.json', '--dependency', 'palette.golden-extension']).selectedDependencies, [
	{ id: 'studio.palette', version: '1.0.0', digest: description.digest }
]);
const lookup = description.services[0];
const proxy = {
	...lookup,
	owner: 'studio.lookup-user',
	key: 'studio.lookup-user.proxy@1',
	methods: [{ ...lookup.methods[0], handler: 'proxy-color' }]
};
const dependencies = [{ id: description.package, range: '^1.0.0' }];
const usesServices = [{ owner: description.package, key: lookup.key, methods: ['color'] }];
const permissions = [{ kind: 'service', scope: 'palette-read', required: true }];
const consumer = {
	format: publisher.format,
	sdkAbi: publisher.sdkAbi,
	id: proxy.owner,
	name: 'Lookup User',
	version: '1.0.0',
	dependencies,
	usesServices,
	permissions,
	publishesServices: [proxy],
	behavior: 'behavior.js'
};
const relay = archive(['pack', 'lookup-user.golden-extension', '--host', 'host.json', '--dependency', 'palette.golden-extension'], {
	input: frame(consumer, [['behavior.js', mustNotRun]])
});
assert.deepEqual(relay.compatibility.serviceProviders, [{
	key: lookup.key, owner: description.package, version: description.version, minor: lookup.minor
}]);
archive(['publisher-sdk', 'lookup-user.golden-extension', 'lookup-user-sdk']);

const authorSdk = path.join(output, 'node_modules/@golden/sdk');
await cp(path.join(golden, 'packages/golden-sdk'), authorSdk, { recursive: true });
const levelSource = await readFile(path.join(fixtures, 'extension.ts'), 'utf8');
await writeFile(path.join(output, 'extension.ts'), levelSource);
await writeFile(path.join(output, 'publisher.ts'), `
import { defineExtension } from "@golden/sdk";
const lookup = ${JSON.stringify(lookup)} as const;
export default defineExtension({
  id: "studio.palette", name: "Palette", version: "1.0.0",
  publishesServices: [lookup],
  contributes: [{ id: "original", contract: "studio.palette.mix", major: 1, kind: "provide", handler: "mix" }],
  activate(ctx) {
    ctx.features.bind("mix", ({ a, b, mix }) => ({ rgb: a.map((value, i) => value * mix + b[i] * (1 - mix)) }));
    ctx.services.bind("lookup-color", async (name) => name.length);
  }
});
`);
await writeFile(path.join(output, 'consumer.ts'), `
import { defineExtension } from "@golden/sdk";
export default defineExtension({
  id: "studio.lookup-user", name: "Lookup User", version: "1.0.0",
  dependencies: ${JSON.stringify(dependencies)},
  usesServices: ${JSON.stringify(usesServices)},
  permissions: ${JSON.stringify(permissions)},
  publishesServices: [${JSON.stringify(proxy)}],
  activate(ctx) {
    ctx.services.bind("proxy-color", async (name, { services }) => {
      const lookup = services.resolve("studio.palette.lookup@1", "color");
      return lookup ? await lookup(name) : 0;
    });
  }
});
`);
const options = ['--strict', '--noEmit', '--target', 'es2022', '--module', 'esnext', '--moduleResolution', 'bundler'];
const declarations = ['host-sdk/contracts.d.ts', 'palette-sdk/contracts.d.ts', 'lookup-user-sdk/contracts.d.ts'];
run(process.execPath, [ts, ...options, ...declarations, 'extension.ts', 'publisher.ts', 'consumer.ts']);
for (const [file, invalidSource, diagnostic] of [
	['invalid-handler.ts', levelSource.replace('bind("double"', 'bind("typo"'), /TS2345[\s\S]*"typo"/],
	['invalid-output.ts', levelSource.replace('value * 2', 'String(value)'), /TS2322[\s\S]*string/]
]) {
	await writeFile(path.join(output, file), invalidSource);
	const result = run(process.execPath, [ts, ...options, ...declarations, file], { status: 2 });
	assert.ok(result.stdout.includes(file + '(16,'), result.stdout);
	assert.match(result.stdout, diagnostic);
	await writeFile(path.join(output, file + '.log'), result.stdout);
}

if (JSON.parse(host).classes.includes('nativeHelper')) {
	const root = path.join(output, 'native-source');
	await mkdir(path.join(root, 'payload'), { recursive: true });
	await writeFile(path.join(root, 'payload/helper.exe'), 'opaque executable fixture');
	await writeFile(path.join(root, 'payload/private.dll'), 'opaque dependency fixture');
	await writeFile(path.join(root, 'extension.ts'), `
import { defineExtension } from "@golden/sdk";
export default defineExtension({
	id: "studio.native-fixture", name: "Native Author Fixture", version: "1.0.0",
	permissions: [{ kind: "nativeHelper", scope: "windows-x64", required: true }],
	variants: [{ id: "windows-x64", os: "windows", arch: "x86_64", execution: "nativeHelper",
		path: "payload/helper.exe", dependencies: ["payload/private.dll"] }],
	publishesServices: [{
		owner: "studio.native-fixture", key: "studio.native-fixture.read@1", minor: 0,
		execution: "nativeHelper", effect: "readOnly", cancellation: "cancel",
		methods: [{ id: "sample", scope: "sample", input: { root: { kind: "boolean" }, definitions: [] },
			output: { root: { kind: "boolean" }, definitions: [] },
			budget: { maxInputBytes: 64, maxOutputBytes: 64, timeoutMs: 1000 } }]
	}]
});
`);
	const cli = path.join(golden, 'packages/golden-extension-tool/cli.mjs');
	run(process.execPath, [cli, 'pack', root, '--host', 'host.json', '--out', 'native.golden-extension', '--json'], {
		environment: { GOLDEN_EXTENSION_ARCHIVE: archiveBin }
	});
	const packed = archive(['inspect', 'native.golden-extension', '--host', 'host.json']);
	assert.equal(packed.compatibility.compatible, true);
	assert.deepEqual(packed.inspection.manifest.files.map(({ path }) => path), ['payload/helper.exe', 'payload/private.dll']);
}

await writeFile(path.join(output, 'verification.json'), JSON.stringify({
	host: sha(host), level: frozen, publisher: description.digest, typescript: run(process.execPath, [ts, '--version']).stdout.trim()
}, null, 2) + '\n');
console.log('Verified SDK exports, deterministic archives, offline inspection and strict TypeScript authoring.');
