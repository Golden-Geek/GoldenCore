import assert from 'node:assert/strict';
import { once } from 'node:events';
import { createServer } from 'node:http';
import test from 'node:test';
import { connectHost } from '../host.mjs';

test('parallel calls share one credential and failed edits are never replayed', async () => {
	const requests = [];
	let sessions = 0;
	const server = createServer(async (req, res) => {
		const chunks = [];
		for await (const chunk of req) chunks.push(chunk);
		requests.push({
			path: req.url,
			body: JSON.parse(Buffer.concat(chunks)),
			auth: req.headers.authorization
		});
		switch (req.url) {
			case '/api/ui/session':
				res.end(JSON.stringify({ token: 'test-' + ++sessions }));
				break;
			case '/api/ui/intent':
				res.writeHead(401).end('Session expired');
				break;
			case '/api/ui/session/revoke':
				res.writeHead(204).end();
				break;
			default:
				res.end('{}');
		}
	});
	server.listen(0, '127.0.0.1');
	await once(server, 'listening');
	try {
		const host = connectHost('http://127.0.0.1:' + server.address().port);
		await Promise.all([host.snapshot('wholeGraph'), host.snapshot('wholeGraph')]);
		assert.equal(sessions, 1);
		assert.deepEqual(requests[0].body.capabilities, {
			observe: true,
			author: true,
			project_files: false,
			scripts: false
		});
		await assert.rejects(host.intent({ kind: 'undo' }), /HTTP 401/);
		await host.snapshot('wholeGraph');
		assert.equal(sessions, 2);
		assert.equal(requests.filter((req) => req.path === '/api/ui/intent').length, 1);
		assert.deepEqual(
			requests.filter((req) => req.path === '/api/ui/snapshot').map((req) => req.auth),
			['Bearer test-1', 'Bearer test-1', 'Bearer test-2']
		);
		await host.close();
		assert.equal(requests.at(-1).path, '/api/ui/session/revoke');
		assert.equal(requests.at(-1).auth, 'Bearer test-2');
	} finally {
		await new Promise((resolve) => server.close(resolve));
	}
});
