import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { access, mkdir, unlink, writeFile } from 'node:fs/promises';
import net from 'node:net';
import path from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';

const [executable, evidence, lane = 'headless', surface = 'automation', compiledPackage, scenario = 'installed'] = process.argv.slice(2);
assert(executable && evidence && ['headless', 'desktop'].includes(lane), 'pass the Level fixture binary, a new evidence directory and a lane');
assert(['automation', 'script'].includes(surface), 'choose the automation or script surface');
assert(['installed', 'development'].includes(scenario), 'choose the installed or development scenario');
const directory = path.resolve(evidence);
await mkdir(directory);
async function listener() {
	const socket = net.createServer().listen(0, '127.0.0.1');
	await once(socket, 'listening');
	return socket;
}
const host = await listener();
const debuggerListener = lane === 'desktop' ? await listener() : null;
const { port } = host.address();
const debugPort = debuggerListener?.address().port;
await Promise.all([host, debuggerListener].filter(Boolean).map((socket) => new Promise((resolve) => socket.close(resolve))));
const stop = path.join(directory, 'stop');
const app = spawn(path.resolve(executable), [
	...(lane === 'headless' ? ['--headless'] : ['--automation-webview-debug-port', String(debugPort)]),
	'--no-remote', '--automation-shutdown-file', stop
], {
	windowsHide: true,
	env: {
		...process.env, APPDATA: directory, LOCALAPPDATA: directory, XDG_DATA_HOME: directory, XDG_CONFIG_HOME: directory,
		GC_UI_BIND: `127.0.0.1:${port}`, GOLDEN_EXTENSION_FIXTURE_GATE: directory,
		...(compiledPackage && { GOLDEN_LEVEL_COMPILED_PACKAGE: path.resolve(compiledPackage) }),
		...(scenario === 'development' && { GOLDEN_LEVEL_DEVELOPMENT_FIXTURE: '1' })
	}
});
const exit = once(app, 'exit');
exit.catch(() => {});
let log = '';
for (const pipe of [app.stdout, app.stderr]) pipe.on('data', (data) => (log += data));
const base = `http://127.0.0.1:${port}/api/ui`;
const trace = [];
const scriptReceipts = [];
const identity = 'fixture.core:identity';
const double = 'studio.levels:double';
let socket;
let webview;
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
	const url = `${base}/${route}`;
	const options = {
		method: 'POST',
		headers: { 'content-type': 'application/json', ...(token && { authorization: `Bearer ${token}` }) },
		body: JSON.stringify(body)
	};
	if (webview) {
		const result = await evaluate(`(async () => {
			const response = await fetch(${JSON.stringify(url)}, ${JSON.stringify(options)});
			return { status: response.status, ok: response.ok, value: await response.json() };
		})()`);
		assert(result.ok, `${route} ${result.status} ${JSON.stringify(result.value)}`);
		return result.value;
	}
	const response = await fetch(url, { ...options, signal: AbortSignal.timeout(6000) });
	const value = await response.json();
	assert(response.ok, `${route} ${response.status} ${JSON.stringify(value)}`);
	return value;
}

async function connectDesktop() {
	const deadline = Date.now() + 15000;
	const endpoint = `http://127.0.0.1:${debugPort}/json/list`;
	while (Date.now() < deadline) {
		const targets = await fetch(endpoint, { signal: AbortSignal.timeout(800) })
			.then((response) => response.json()).catch(() => []);
		const page = targets.find((target) =>
			target.type === 'page' && new URL(target.url).origin === new URL(base).origin
		);
		if (!page) {
			await delay(40);
			continue;
		}
		const address = new URL(page.webSocketDebuggerUrl);
		assert.equal(address.port, String(debugPort));
		assert(['127.0.0.1', 'localhost'].includes(address.hostname));
		webview = new WebSocket(address);
		await waitForOpen(webview, 'WebView debugger');
		const pageState = await evaluate('({ title: document.title, origin: location.origin, state: document.visibilityState })');
		assert.deepEqual(pageState, { title: 'Golden Level Fixture', origin: new URL(base).origin, state: 'visible' });
		await writeFile(path.join(directory, 'webview.json'), JSON.stringify(pageState, null, 2));
		return;
	}
	assert.fail(`owned desktop WebView did not become available\n${log}`);
}

function waitForOpen(connection, name) {
	return new Promise((resolve, reject) => {
		const timer = setTimeout(() => reject(new Error(`${name} connection timed out`)), 6000);
		connection.addEventListener('open', () => {
			clearTimeout(timer);
			resolve();
		}, { once: true });
		connection.addEventListener('error', () => {
			clearTimeout(timer);
			reject(new Error(`${name} connection failed`));
		}, { once: true });
	});
}

async function openTransport(session) {
	const url = base.replace('http:', 'ws:') + '/ws';
	const hello = { kind: 'hello', protocol_version: session.protocol_version };
	if (webview) {
		await evaluate(`new Promise((resolve, reject) => {
			const connection = new WebSocket(${JSON.stringify(url)}, ${JSON.stringify(session.websocket_protocols)});
			const timer = setTimeout(() => reject(new Error('WebView UI socket timed out')), 5000);
			connection.addEventListener('open', () => {
				clearTimeout(timer);
				globalThis.levelFixtureSocket = connection;
				connection.send(${JSON.stringify(JSON.stringify(hello))});
				resolve(true);
			}, { once: true });
			connection.addEventListener('error', () => {
				clearTimeout(timer);
				reject(new Error('WebView UI socket failed to connect'));
			}, { once: true });
		})`);
	} else {
		socket = new WebSocket(url, session.websocket_protocols);
		await waitForOpen(socket, 'headless UI socket');
		socket.send(JSON.stringify(hello));
	}
}

function evaluate(expression) {
	const id = ++requestId;
	return new Promise((resolve, reject) => {
		const timer = setTimeout(() => {
			webview.removeEventListener('message', receive);
			reject(new Error('WebView evaluation timed out'));
		}, 6000);
		function receive({ data }) {
			const frame = JSON.parse(data);
			if (frame.id !== id) return;
			clearTimeout(timer);
			webview.removeEventListener('message', receive);
			const failure = frame.error ?? frame.result.exceptionDetails;
			if (failure) reject(new Error(JSON.stringify(failure)));
			else resolve(frame.result.result.value);
		}
		webview.addEventListener('message', receive);
		webview.send(JSON.stringify({ id, method: 'Runtime.evaluate', params: { expression, awaitPromise: true, returnByValue: true } }));
	});
}

function wsRequest(request, resultFromFrame) {
	const id = `level-${++requestId}`;
	const outbound = JSON.stringify({ ...request, request_id: id });
	if (webview) {
		return evaluate(`new Promise((resolve, reject) => {
			const connection = globalThis.levelFixtureSocket;
			const requestId = ${JSON.stringify(id)};
			const extract = ${resultFromFrame.toString()};
			const timer = setTimeout(() => {
				connection.removeEventListener('message', receive);
				reject(new Error('WebView UI request timed out'));
			}, 5000);
			function receive({ data }) {
				const frame = JSON.parse(data);
				const result = extract(frame, requestId);
				const error = frame.kind === 'error' && frame.request_id === requestId;
				if (!result && !error) return;
				clearTimeout(timer);
				connection.removeEventListener('message', receive);
				if (error) reject(new Error(frame.message));
				else resolve(result);
			}
			connection.addEventListener('message', receive);
			connection.send(${JSON.stringify(outbound)});
		})`);
	}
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
		socket.send(outbound);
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

const apply = (target) => ({
	kind: 'invokeAppOperation',
	namespace: 'golden.extension-command',
	operation: 'invoke',
	payload: { id: 'fixture.core:apply-level', target }
});
const getValue = (snapshot) => level(snapshot).value.data.param.value.Float;

async function eventsSince(snapshot) {
	const { batch: { events } } = await post('replay', {
		scope: 'wholeGraph', from: { project_generation: snapshot.project_generation, at: snapshot.at }
	});
	return events;
}

const scriptDriver = (snapshot) => snapshot.nodes.find((node) => node.decl_id === 'level_driver');
const scriptIntent = (snapshot, id) => ({
	kind: 'sendNodeEvent',
	node: scriptDriver(snapshot).node_id,
	topic: 'fixture-level-apply',
	payload: { callback: 'applyLevel', args: [id, level(snapshot).root.uuid] }
});

async function applyScript(snapshot, expectedCode) {
	const id = `script-${++requestId}`;
	const driver = scriptDriver(snapshot);
	assert(driver, 'authored script missing');
	assert((await post('intent', scriptIntent(snapshot, id))).success);
	const deadline = Date.now() + 6000;
	while (Date.now() < deadline) {
		const event = (await eventsSince(snapshot)).find((candidate) =>
			candidate.topic === 'fixture-level-reply' && candidate.origin === driver.node_id && candidate.payload.request_id === id
		);
		if (!event) {
			await delay(20);
			continue;
		}
		const reply = event.payload;
		scriptReceipts.push(reply);
		if (reply.status === 'applied') return { success: true, result: { value: reply.value } };
		assert.equal(reply.status, 'rejected');
		assert.match(reply.message, expectedCode === 'stale_generation'
			? /^StaleGeneration: extension registry changed/
			: /value 12 is higher than max 10/i);
		return { success: false, error_code: expectedCode };
	}
	assert.fail(`script did not deliver the committed result for ${id}\n${log}`);
}

async function run(label, before, expected, route = 'http') {
	const intent = apply(level(before).root.uuid);
	const via = surface === 'script' ? 'script' : route;
	const ack = via === 'script' ? await applyScript(before, expected.code)
		: via === 'http' ? await post('intent', intent)
		: await wsIntent(intent, before.project_generation);
	const after = await post('snapshot');
	const events = (await eventsSince(before)).filter((event) =>
		event.kind === 'paramChanged' && event.param === level(before).value.node_id
	);
	const entry = {
		label, route: via, success: ack.success, code: ack.error_code, result: ack.result?.value,
		value: getValue(after), undoDelta: after.history.undo_len - before.history.undo_len,
		valueEvents: events.map((event) => event.new_value.Float)
	};
	trace.push(entry);
	assert.deepEqual(entry, { label, route: via, code: undefined, ...expected });
	if (via !== 'script') assert.deepEqual(ack.history, after.history);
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

function rejection(value, code) {
	return { success: false, code, result: undefined, value, undoDelta: 0, valueEvents: [] };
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
	if (lane === 'desktop') await connectDesktop();
	const session = await post('session');
	token = session.token;
	const staged = await post('snapshot');
	await run('identity', staged, success(3, identity, null, 'default'));
	await resume('staged');

	await phase('enabled');
	await openTransport(session);
	const defaultResult = await run('enabled default', await post('snapshot'), success(3, identity, null, 'default'), 'ws');
	const selection = await post('intent', {
		kind: 'setParam', node: level(defaultResult).choice.node_id, value: { Enum: double }, behaviour: 'Append'
	});
	assert(selection.success);
	assert.equal(selection.history.undo_len, defaultResult.history.undo_len + 1);
	const selected = await post('snapshot');
	const doubled = await run('double', selected, success(6, double, double, 'selected', true));
	await run('reject 12', doubled, rejection(6, 'rejected'));
	const saved = await reopen(await undo());
	await writeFile(path.join(directory, 'reply.arm'), '');
	const pending = run('reopened double', saved, success(6, double, double, 'selected', true), 'ws');
	pending.catch(() => {});
	await phase('reply');
	assert.equal(getValue(await wsSnapshot()), 3, 'WebSocket snapshot should complete before the parked decision');
	await resume('reply');
	await pending;
	const beforeUpdate = await undo();
	await unlink(path.join(directory, 'reply.ready'));
	await unlink(path.join(directory, 'reply.resume'));
	await writeFile(path.join(directory, 'reply.arm'), '');
	const stale = run('reject old reply after update', beforeUpdate, rejection(3, 'stale_generation'), 'ws');
	stale.catch(() => {});
	await phase('reply');
	await resume('enabled');

	await phase('updated');
	await resume('reply');
	await stale;
	await run('triple', await post('snapshot'), success(9, double, double, 'selected', true), 'ws');
	await undo();
	await resume('updated');

	await phase('failed-update');
	await run('triple after failed update', await post('snapshot'), success(9, double, double, 'selected', true));
	await undo();
	await resume('failed-update');

	if (scenario === 'development') {
		await phase('disconnected');
		const disconnected = await reopen(await post('snapshot'));
		await run('disconnected double', disconnected, success(6, double, double, 'selected', true), 'ws');
		await undo();
		await resume('disconnected');
	} else {
		await phase('disabled');
		const disabled = await reopen(await post('snapshot'));
		await run('disabled fallback', disabled, success(3, identity, double, 'fallback'), 'ws');
		await resume('disabled');
	}

	await phase('restored');
	const restored = await run('restored triple', await post('snapshot'), success(9, double, double, 'selected', true));
	const reopened = await reopen(restored);
	await writeFile(path.join(directory, 'saved-values.json'), JSON.stringify({
		value: getValue(reopened),
		selection: level(reopened).choice.data.param.value.Enum
	}, null, 2));
	if (webview) await evaluate('(globalThis.levelFixtureSocket.close(), true)');
	else socket?.close();
	await resume('restored');
	const [code] = await exit;
	assert.equal(code, 0, log);
	console.log(JSON.stringify({ lane, surface, trace }));
} finally {
	socket?.close();
	webview?.close();
	if (app.exitCode === null) {
		await writeFile(stop, 'automation finished');
		await Promise.race([exit, delay(5000)]);
		if (app.exitCode === null) app.kill();
	}
	await writeFile(path.join(directory, 'host.log'), log);
	await writeFile(path.join(directory, 'trace.json'), JSON.stringify(trace, null, 2));
	const semantics = trace.map(({ route, ...entry }) => entry);
	await writeFile(path.join(directory, 'semantics.json'), JSON.stringify(semantics, null, 2));
	if (surface === 'script') {
		await writeFile(path.join(directory, 'script-receipts.json'), JSON.stringify(scriptReceipts, null, 2));
	}
}
