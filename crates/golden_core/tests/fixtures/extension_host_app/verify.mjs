import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { access, mkdir, writeFile } from 'node:fs/promises';
import net from 'node:net';
import path from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';

const [binary, evidence] = process.argv.slice(2).map((value) => path.resolve(value));
assert(binary && evidence, 'pass the fixture binary and a new evidence directory');
await mkdir(evidence);
for (const mode of ['headless', 'desktop']) await verify(mode);

async function verify(mode) {
	const directory = path.join(evidence, mode);
	await mkdir(directory);
	const listener = net.createServer().listen(0, '127.0.0.1');
	await once(listener, 'listening');
	const { port } = listener.address();
	await new Promise((resolve) => listener.close(resolve));
	const stop = path.join(directory, 'stop');
	const app = spawn(binary, [...(mode === 'headless' ? ['--headless'] : []), '--no-remote', '--automation-shutdown-file', stop], {
		windowsHide: true,
		env: { ...process.env, APPDATA: directory, XDG_DATA_HOME: directory, GC_UI_BIND: `127.0.0.1:${port}`, GOLDEN_EXTENSION_FIXTURE_GATE: directory }
	});
	const exit = once(app, 'exit');
	exit.catch(() => {});
	let log = '';
	for (const pipe of [app.stdout, app.stderr]) pipe.on('data', (data) => (log += data));
	const base = `http://127.0.0.1:${port}/api/ui`;
	const itemType = 'blueprint::extensions::fixture.folders:folder';
	const item = (snapshot) => snapshot.nodes.find((node) => node.creatable_user_items?.some((entry) => entry.node_type === itemType));
	let token;
	let socket;
	async function until(predicate, description) {
		const deadline = Date.now() + 12000;
		while (!(await predicate())) {
			assert(app.exitCode === null && Date.now() < deadline, `${mode} timed out waiting for ${description}\n${log}`);
			await delay(25);
		}
	}
	const phase = (name) => until(() => access(path.join(directory, `${name}.ready`)).then(() => true, () => false), name);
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
	try {
		await phase('staged');
		const session = await post('session');
		token = session.token;
		const staged = await post('snapshot');
		assert(!item(staged));

		const catalogEvents = [];
		socket = new WebSocket(base.replace('http:', 'ws:') + '/ws', session.websocket_protocols);
		const opened = once(socket, 'open');
		socket.addEventListener('message', ({ data }) => {
			const frame = JSON.parse(data);
			log += `[observer] ${data}\n`;
			for (const delta of frame.deltas ?? []) {
				if (delta.plane === 'catalog') {
					for (const event of delta.batch.events) {
						if (event.topic === 'golden.extension_catalog_changed') catalogEvents.push(event.payload);
					}
				}
			}
		});
		await opened;
		socket.send(JSON.stringify({ kind: 'hello', protocol_version: session.protocol_version }));
		function subscribe({ project_generation, at }) {
			socket.send(JSON.stringify({
				kind: 'subscribe', subscription_id: 'catalog',
				interest: { view_id: 'catalog', scope: 'wholeGraph', planes: ['catalog'] },
				from: { project_generation, at }
			}));
		}
		subscribe(staged);
		await resume('staged');
		await phase('enabled');
		await until(() => catalogEvents.length === 1, 'live catalog addition');
		assert(catalogEvents[0].catalogs.some(({ items }) => items.some((entry) => entry.node_type === itemType)));
		const enabled = await post('snapshot');
		assert(item(enabled));
		assert.deepEqual(enabled.history, staged.history);
		assert.equal(enabled.project_generation, staged.project_generation);

		const document = path.join(directory, 'fixture.' + enabled.project_file.extension);
		assert((await post('project-save', { path: document })).ok);
		assert((await post('project-new')).ok);
		assert(item(await post('snapshot')));
		assert.equal((await post('project-load', { path: document })).path, document);
		const reopened = await post('snapshot');
		assert(item(reopened));
		const receipt = await post('intent', { kind: 'createUserItem', parent: item(reopened).node_id, node_type: itemType });
		assert(receipt.success, JSON.stringify(receipt));
		const authored = await post('snapshot');
		subscribe(authored);
		await resume('enabled');
		await phase('disabled');
		await until(() => catalogEvents.length === 2, 'live catalog removal');
		assert(catalogEvents[1].catalogs.every(({ items }) => items.every((entry) => entry.node_type !== itemType)));
		const disabled = await post('snapshot');
		assert(!item(disabled));
		assert.deepEqual(disabled.history, authored.history);
		assert.equal(disabled.nodes.length, authored.nodes.length);
		socket.close();
		await resume('disabled');
		const [code] = await exit;
		assert.equal(code, 0, log);
		console.log(`${mode} passed live catalog, authoring, Save/New/Open and shutdown\n${log.trim()}`);
	} finally {
		socket?.close();
		if (app.exitCode === null) {
			await writeFile(stop, 'observer finished');
			await Promise.race([exit, delay(5000)]);
			if (app.exitCode === null) app.kill();
		}
		await writeFile(path.join(directory, 'host.log'), log);
	}
}
