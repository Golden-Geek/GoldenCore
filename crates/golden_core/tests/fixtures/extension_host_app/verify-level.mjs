import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { access, mkdir, writeFile } from 'node:fs/promises';
import net from 'node:net';
import path from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';

const [executable, evidence, lane = 'headless'] = process.argv.slice(2);
assert(executable && evidence && ['headless', 'desktop'].includes(lane), 'pass the Level fixture binary, a new evidence directory and a lane');
const directory = path.resolve(evidence);
await mkdir(directory);
const listener = net.createServer().listen(0, '127.0.0.1');
await once(listener, 'listening');
const { port } = listener.address();
await new Promise((resolve) => listener.close(resolve));
const stop = path.join(directory, 'stop');
const app = spawn(path.resolve(executable), [
	...(lane === 'headless' ? ['--headless'] : []), '--no-remote', '--automation-shutdown-file', stop
], {
	windowsHide: true,
	env: {
		...process.env, APPDATA: directory, LOCALAPPDATA: directory, XDG_DATA_HOME: directory, XDG_CONFIG_HOME: directory,
		GC_UI_BIND: `127.0.0.1:${port}`, GOLDEN_EXTENSION_FIXTURE_GATE: directory
	}
});
const exit = once(app, 'exit');
exit.catch(() => {});
let log = '';
for (const pipe of [app.stdout, app.stderr]) pipe.on('data', (data) => (log += data));
const base = `http://127.0.0.1:${port}/api/ui`;
const trace = [];
const identity = 'fixture.core:identity';
const double = 'studio.levels:double';
let socket;
let token;
let requestId = 0;

async function phase(name) {
	const ready = path.join(directory, `${name}.ready`);
	const deadline = Date.now() + 20000;
	while (!(await access(ready).then(() => true, () => false))) {
		assert(app.exitCode === null && Date.now() < deadline, `host stopped waiting for ${name}\n${log}`);
		await delay(25);
	}
}

const resume = (name) => writeFile(path.join(directory, `${name}.resume`), '');

async function post(route, body = {}) {
	const response = await fetch(`${base}/${route}`, {
		method: 'POST',
		headers: { 'content-type': 'application/json', ...(token && { authorization: `Bearer ${token}` }) },
		body: JSON.stringify(body),
		signal: AbortSignal.timeout(6000)
	});
	const result = await response.json();
	assert(response.ok, `${route} ${response.status} ${JSON.stringify(result)}`);
	return result;
}

function wsRequest(request, resultFromFrame) {
	const id = `level-${++requestId}`;
	return new Promise((resolve, reject) => {
		const timer = setTimeout(() => {
			socket.removeEventListener('message', receive);
			reject(new Error(`WebSocket timed out waiting for ${id}\n${log}`));
		}, 6000);
		function receive({ data }) {
			const frame = JSON.parse(data);
			const result = resultFromFrame(frame, id);
			const error = frame.kind === 'error' && frame.request_id === id;
			if (!result && !error) return;
			clearTimeout(timer);
			socket.removeEventListener('message', receive);
			if (error) reject(new Error(frame.message));
			else resolve(result);
		}
		socket.addEventListener('message', receive);
		socket.send(JSON.stringify({ ...request, request_id: id }));
	});
}

const wsIntent = (intent, projectGeneration) => wsRequest(
	{ kind: 'intent', project_generation: projectGeneration, intent },
	(frame, id) => frame.update?.request_id === id && frame.update.acknowledgement
);
const wsSnapshot = () => wsRequest(
	{ kind: 'snapshot', scope: 'wholeGraph' },
	(frame, id) => frame.kind === 'snapshot' && frame.request_id === id && frame.snapshot
);

function level(snapshot) {
	const root = snapshot.nodes.find((node) => node.node_type === 'level');
	assert(root, 'Level item missing');
	const value = snapshot.nodes.find((node) => root.children.includes(node.node_id) && node.decl_id === 'value');
	const choice = snapshot.nodes.find((node) => node.decl_id === 'level_transform');
	return { root, value, choice };
}

const apply = (target) => ({ kind: 'invokeAppOperation', namespace: 'fixture', operation: 'apply-level', payload: { target } });
const getValue = (snapshot) => level(snapshot).value.data.param.value.Float;

async function changesSince(snapshot) {
	const { batch: { events } } = await post('replay', {
		scope: 'wholeGraph', from: { project_generation: snapshot.project_generation, at: snapshot.at }
	});
	return events.filter((event) => event.kind === 'paramChanged' && event.param === level(snapshot).value.node_id);
}

async function run(label, before, expected, route = 'http') {
	const intent = apply(level(before).root.uuid);
	const ack = route === 'http' ? await post('intent', intent) : await wsIntent(intent, before.project_generation);
	const after = await post('snapshot');
	const events = await changesSince(before);
	const entry = {
		label, route, success: ack.success, code: ack.error_code, result: ack.result?.value,
		value: getValue(after), undoDelta: after.history.undo_len - before.history.undo_len,
		valueEvents: events.map((event) => event.new_value.Float)
	};
	trace.push(entry);
	assert.deepEqual(entry, { label, route, code: undefined, ...expected });
	assert.deepEqual(ack.history, after.history);
	assert.equal(after.project_generation, before.project_generation);
	assert.equal(level(after).root.uuid, level(before).root.uuid);
	if (entry.undoDelta === 0) assert.equal(after.history.current_history_state_id, before.history.current_history_state_id);
	return after;
}

function success(value, implementation, requested, status, changed = false) {
	return {
		success: true, result: { implementation, requested, status, output: { value } },
		value, undoDelta: Number(changed), valueEvents: changed ? [value] : []
	};
}

async function undo() {
	assert((await post('intent', { kind: 'undo' })).success);
	const snapshot = await post('snapshot');
	assert.equal(getValue(snapshot), 3);
	return snapshot;
}

async function reopen(snapshot) {
	const document = path.join(directory, `level.${snapshot.project_file.extension}`);
	assert((await post('project-save', { path: document })).ok);
	assert((await post('project-new')).ok);
	assert.equal((await post('project-load', { path: document })).path, document);
	const opened = await post('snapshot');
	assert.equal(level(opened).root.uuid, level(snapshot).root.uuid);
	assert.equal(level(opened).choice.data.param.value.Enum, double);
	assert.equal(getValue(opened), getValue(snapshot));
	return opened;
}

try {
	await phase('staged');
	const session = await post('session');
	token = session.token;
	const staged = await post('snapshot');
	await run('identity', staged, success(3, identity, null, 'default'));
	await resume('staged');

	await phase('enabled');
	socket = new WebSocket(base.replace('http:', 'ws:') + '/ws', session.websocket_protocols);
	await once(socket, 'open');
	socket.send(JSON.stringify({ kind: 'hello', protocol_version: session.protocol_version }));
	const defaultResult = await run('enabled default', await post('snapshot'), success(3, identity, null, 'default'), 'ws');
	const selection = await post('intent', {
		kind: 'setParam', node: level(defaultResult).choice.node_id, value: { Enum: double }, behaviour: 'Append'
	});
	assert(selection.success);
	assert.equal(selection.history.undo_len, defaultResult.history.undo_len + 1);
	const selected = await post('snapshot');
	const doubled = await run('double', selected, success(6, double, double, 'selected', true));
	await run('reject 12', doubled, { success: false, code: 'rejected', result: undefined, value: 6, undoDelta: 0, valueEvents: [] });
	const saved = await reopen(await undo());
	await writeFile(path.join(directory, 'reply.arm'), '');
	const pending = run('reopened double', saved, success(6, double, double, 'selected', true), 'ws');
	pending.catch(() => {});
	await phase('reply');
	assert.equal(getValue(await wsSnapshot()), 3, 'WebSocket snapshot should complete before the parked decision');
	await resume('reply');
	await pending;
	await undo();
	await resume('enabled');

	await phase('updated');
	await run('triple', await post('snapshot'), success(9, double, double, 'selected', true), 'ws');
	await undo();
	await resume('updated');

	await phase('failed-update');
	await run('triple after failed update', await post('snapshot'), success(9, double, double, 'selected', true));
	await undo();
	await resume('failed-update');

	await phase('disabled');
	const disabled = await reopen(await post('snapshot'));
	await run('disabled fallback', disabled, success(3, identity, double, 'fallback'), 'ws');
	await resume('disabled');

	await phase('restored');
	const restored = await run('restored triple', await post('snapshot'), success(9, double, double, 'selected', true));
	await reopen(restored);
	socket.close();
	await resume('restored');
	const [code] = await exit;
	assert.equal(code, 0, log);
	console.log(JSON.stringify({ lane, trace }));
} finally {
	socket?.close();
	if (app.exitCode === null) {
		await writeFile(stop, 'automation finished');
		await Promise.race([exit, delay(5000)]);
		if (app.exitCode === null) app.kill();
	}
	await writeFile(path.join(directory, 'host.log'), log);
	await writeFile(path.join(directory, 'trace.json'), JSON.stringify(trace, null, 2));
}
