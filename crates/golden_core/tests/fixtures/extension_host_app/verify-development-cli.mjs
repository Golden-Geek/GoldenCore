import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import net from 'node:net';
import path from 'node:path';
import { createInterface } from 'node:readline';
import { setTimeout as delay } from 'node:timers/promises';

const [executable, bundle, installed, evidence, lane = 'headless'] = process.argv.slice(2);
assert(executable && bundle && installed && evidence && ['headless', 'desktop'].includes(lane));
const root = path.resolve(evidence);
const project = path.join(root, 'levels');
const hostJson = path.join(root, 'sdk.json');
const sentinel = path.join(root, 'stop');
const bin = path.resolve(bundle, 'bin', process.platform === 'win32' ? 'node.exe' : 'node');
const cli = path.resolve(bundle, 'node_modules/@golden/extension-tool/cli.mjs');
const packageId = 'studio.levels';
const implementation = 'studio.levels:double';
const sourceFile = path.join(project, 'extension.ts');
const helperFile = path.join(project, 'multiplier.ts');
const trace = [];
const events = [];
let connect;
let author;
let app;
let appLog = '';
let token;

await mkdir(root);
const listener = net.createServer().listen(0, '127.0.0.1');
await once(listener, 'listening');
const { port } = listener.address();
await new Promise((resolve) => listener.close(resolve));
const outerEnv = {
	...process.env, APPDATA: root, LOCALAPPDATA: root, XDG_DATA_HOME: root, XDG_CONFIG_HOME: root,
	GC_UI_BIND: '127.0.0.1:' + port, GOLDEN_EXTENSION_FIXTURE_GATE: root
};
const authorEnv = {
	...outerEnv, PATH: process.platform === 'win32' ? path.join(process.env.SystemRoot, 'System32') : '/usr/bin:/bin'
};
for (const name of ['NODE_OPTIONS', 'NODE_PATH', 'GOLDEN_EXTENSION_ARCHIVE', 'GOLDEN_EXTENSION_TEST', 'GOLDEN_EXTENSION_SDK_ARCHIVE']) {
	delete authorEnv[name];
}
const hash = (bytes) => createHash('sha256').update(bytes).digest('hex');
const digest = hash(await readFile(path.resolve(installed)));

function run(bin, args, env = outerEnv) {
	const command = spawnSync(bin, args, { cwd: root, env, windowsHide: true, encoding: 'utf8' });
	assert.ifError(command.error);
	assert.equal(command.status, 0, [command.stdout, command.stderr].join('\n'));
	return command.stdout;
}

function call(args) {
	return JSON.parse(run(bin, [cli, ...args, '--json'], authorEnv));
}

async function until(description, action) {
	const expires = Date.now() + 20000;
	while (Date.now() < expires) {
		const result = await action();
		if (result) return result;
		await delay(25);
	}
	throw new Error('Timed out waiting for ' + description);
}

function nextEvent(name, after = 0) {
	return until('author event ' + name, () => events.slice(after).find(({ event }) => event === name));
}

async function post(route, body = {}, retry = false) {
	let response;
	try {
		response = await fetch('http://127.0.0.1:' + port + '/api/ui/' + route, {
			method: 'POST',
			headers: { 'content-type': 'application/json', ...(token && { authorization: 'Bearer ' + token }) },
			body: JSON.stringify(body),
			signal: AbortSignal.timeout(3000)
		});
	} catch (error) {
		if (retry) return null;
		throw error;
	}
	assert.ok(response.ok, route + ' returned ' + response.status);
	return response.json();
}

async function value(expected, poll = false) {
	const before = await post('snapshot');
	const node = before.nodes.find((entry) => entry.node_type === 'level');
	const receipt = await post('intent', {
		kind: 'invokeAppOperation', namespace: 'fixture', operation: 'apply-level', payload: { target: node.uuid }
	});
	assert.ok(receipt.success, JSON.stringify(receipt));
	assert.equal(receipt.result.value.implementation, implementation);
	const actual = receipt.result.value.output.value;
	if (receipt.history.undo_len > before.history.undo_len) assert((await post('intent', { kind: 'undo' })).success);
	if (!poll) assert.equal(actual, expected);
	return actual === expected;
}

function openAuthor() {
	const child = spawn(bin, [cli, 'dev', project, '--connect', connect, '--json'], {
		cwd: root, env: authorEnv, windowsHide: true
	});
	const closed = once(child, 'close');
	closed.catch(() => {});
	const lines = createInterface({ input: child.stdout });
	lines.on('line', (line) => events.push(JSON.parse(line)));
	createInterface({ input: child.stderr }).on('line', (line) => {
		try { events.push({ event: 'stderr', ...JSON.parse(line) }); }
		catch { events.push({ event: 'stderr' }); }
	});
	return { child, closed };
}

async function closeAuthor() {
	if (!author) return;
	author.child.kill('SIGINT');
	await author.closed;
	author = undefined;
}

try {
	run(path.resolve(executable), ['--export-extension-host', hostJson]);
	call(['create', project, '--id', packageId, '--host', hostJson, '--starter', 'level']);
	const original = await readFile(sourceFile, 'utf8');
	await writeFile(sourceFile, 'import { multiplier } from "./multiplier"\n' + original.replace('value * 2', 'value * multiplier'));
	await writeFile(helperFile, 'export const multiplier = 3\n');

	app = spawn(path.resolve(executable), [
		...(lane === 'headless' ? ['--headless'] : []), '--no-remote', '--automation-shutdown-file', sentinel,
		'--extension-dev', packageId, '--install-extension', path.resolve(installed), '--enable-extension', packageId, digest
	], { env: outerEnv, cwd: root, windowsHide: true });
	const ended = once(app, 'close');
	ended.catch(() => {});
	createInterface({ input: app.stdout }).on('line', (line) => {
		const prefix = 'GOLDEN_EXTENSION_DEVELOPMENT=';
		if (line.startsWith(prefix)) connect = line.slice(prefix.length);
		else appLog += line + '\n';
	});
	app.stderr.on('data', (data) => { appLog += data; });
	await until('host development authorization', () => connect);
	const parsed = new URL(connect);
	const unauthorized = net.createConnection({ host: '127.0.0.1', port: Number(parsed.port) });
	const closed = once(unauthorized, 'close');
	await once(unauthorized, 'connect');
	let refusedBytes = 0;
	unauthorized.on('data', (chunk) => { refusedBytes += chunk.length; });
	unauthorized.end(parsed.pathname === '/' + '0'.repeat(32) ? '1'.repeat(32) : '0'.repeat(32));
	await closed;
	assert.equal(refusedBytes, 0);

	token = (await until('ordinary project session', () => post('session', {}, true))).token;
	const profile = path.join(root, 'extensions/profile.json');
	const installedProfile = await readFile(profile);
	const snapshot = await post('snapshot');
	const choice = snapshot.nodes.find((entry) => entry.decl_id === 'level_transform');
	assert((await post('intent', {
		kind: 'setParam', node: choice.node_id, value: { Enum: implementation }, behaviour: 'Append'
	})).success);
	await value(6);
	trace.push({ state: 'installed', value: 6 });

	author = openAuthor();
	const first = await nextEvent('connected');
	const initial = await nextEvent('applied');
	assert.equal(initial.active.origin.attachment, first.attachment);
	await value(9);
	trace.push({ state: 'development', value: 9 });

	let offset = events.length;
	await writeFile(helperFile, 'export const multiplier =\n');
	const failed = await nextEvent('buildFailed', offset);
	assert.equal(failed.diagnostics[0].details.source.file, 'multiplier.ts');
	assert.ok(failed.diagnostics[0].details.source.line > 0);
	await value(9);
	trace.push({ state: 'syntax error', value: 9 });

	offset = events.length;
	await writeFile(helperFile, 'export const multiplier = 2.5\n');
	const corrected = await nextEvent('applied', offset);
	assert.equal(corrected.active.origin.attachment, first.attachment);
	await value(7.5);
	const debugArchive = path.join(root, 'corrected.golden-extension');
	const debug = call(['pack', project, '--out', debugArchive, '--host', hostJson, '--debug']);
	assert.ok(debug.inspection.manifest.files.some((file) => file.path === 'behavior.js.map'));
	assert.equal(debug.inspection.digest, corrected.active.selection.digest);
	trace.push({ state: 'corrected without restart', value: 7.5, digest: debug.inspection.digest });

	await closeAuthor();
	await until('installed revision after disconnect', () => value(6, true));
	trace.push({ state: 'disconnected', value: 6 });
	offset = events.length;
	author = openAuthor();
	const fresh = await nextEvent('connected', offset);
	assert.notEqual(fresh.attachment, first.attachment);
	const reconnected = await nextEvent('applied', offset);
	assert.equal(reconnected.active.origin.attachment, fresh.attachment);
	await value(7.5);
	trace.push({ state: 'reconnected', value: 7.5 });

	await closeAuthor();
	await until('installed revision after reconnect', () => value(6, true));
	assert.deepEqual(await readFile(profile), installedProfile);
	assert.deepEqual(await readFile(path.join(root, 'extensions/content', digest + '.golden-extension')), await readFile(path.resolve(installed)));
	await writeFile(sentinel, 'done');
	const [code] = await ended;
	assert.equal(code, 0, appLog);
	console.log(JSON.stringify({ lane, trace }));
} finally {
	await closeAuthor();
	if (app?.exitCode === null && app.signalCode === null) {
		const closed = once(app, 'close');
		await writeFile(sentinel, 'done');
		await Promise.race([closed, delay(5000)]);
		if (app.exitCode === null && app.signalCode === null) app.kill();
	}
	await writeFile(path.join(root, 'host.log'), appLog);
	await writeFile(path.join(root, 'trace.json'), JSON.stringify(trace, null, 2));
	await writeFile(path.join(root, 'author-events.json'), JSON.stringify(events, null, 2));
}
