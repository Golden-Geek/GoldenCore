'use strict';

const output = document.getElementById('output');

function initialize(event) {
	if (event.source !== parent || event.data !== 'golden.extension-view' || event.ports.length !== 1)
		return;
	window.removeEventListener('message', initialize);
	const port = event.ports[0];
	let worker,
		timer,
		pending,
		busy = false;
	const fail = () => {
		clearTimeout(timer);
		worker?.terminate();
		port.close();
		output.textContent = 'The extension editor stopped responding.';
	};
	const send = () => {
		if (busy || !pending) return;
		busy = true;
		worker.postMessage(pending);
		pending = undefined;
		timer = setTimeout(fail, 1500);
	};
	port.onmessage = ({ data }) => {
		if (!worker) {
			if (typeof data?.source !== 'string' || data.source.length > 262144) return fail();
			const moduleUrl = URL.createObjectURL(new Blob([data.source], { type: 'text/javascript' }));
			const bootstrap = `
				const post = self.postMessage.bind(self);
				const listen = self.addEventListener.bind(self);
				const revoke = URL.revokeObjectURL.bind(URL);
				for (const name of ['postMessage', 'Worker', 'SharedWorker', 'BroadcastChannel']) {
					for (let owner = self; owner; owner = Object.getPrototypeOf(owner)) {
						if (Object.hasOwn(owner, name)) Object.defineProperty(owner, name, { value: undefined, writable: false, configurable: false });
					}
				}
				const url = ${JSON.stringify(moduleUrl)};
				const editor = import(url).finally(() => revoke(url));
				listen('message', async ({ data }) => {
					try {
						const { default: render } = await editor;
						const text = await render(data);
						post(typeof text === 'string' ? text.slice(0, 4096) : null);
					} catch { post(null); }
				});`;
			const workerUrl = URL.createObjectURL(new Blob([bootstrap], { type: 'text/javascript' }));
			try {
				// An opaque-origin document can start a classic blob worker. The worker
				// imports the package module inside its inherited, network-free policy.
				worker = new Worker(workerUrl);
			} catch {
				URL.revokeObjectURL(moduleUrl);
				return fail();
			} finally {
				URL.revokeObjectURL(workerUrl);
			}
			worker.onmessage = ({ data: text }) => {
				if (!busy || typeof text !== 'string' || text.length > 4096) return fail();
				clearTimeout(timer);
				busy = false;
				output.textContent = text;
				send();
			};
			worker.onerror = fail;
		}
		if (typeof data?.title !== 'string' || !data.fields || typeof data.fields !== 'object')
			return fail();
		pending = { title: data.title, fields: data.fields };
		send();
	};
	port.postMessage('ready');
}

window.addEventListener('message', initialize);
