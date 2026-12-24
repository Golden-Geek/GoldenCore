'use strict';

const output = document.getElementById('output');

function initialize(event) {
	if (event.source !== parent || event.data !== 'golden.extension-view' || event.ports.length !== 1)
		return;
	window.removeEventListener('message', initialize);
	const port = event.ports[0];
	let worker, timer, surface, moduleUrl, workerUrl, pending;
	const maxActionLength = 262144;
	const releaseSources = () => {
		if (moduleUrl) URL.revokeObjectURL(moduleUrl);
		if (workerUrl) URL.revokeObjectURL(workerUrl);
		moduleUrl = workerUrl = undefined;
	};
	const fail = (position) => {
		clearTimeout(timer);
		worker?.terminate();
		releaseSources();
		port.postMessage({ kind: 'failure', position });
		port.close();
		output.textContent = 'The extension editor stopped responding.';
	};
	port.onmessage = ({ data }) => {
		if (data?.kind === 'action') {
			if (
				pending ||
				!worker ||
				surface !== 'text' ||
				typeof data.id !== 'string' ||
				data.id.length > 64 ||
				typeof data.input !== 'string' ||
				data.input.length > maxActionLength
			)
				return fail();
			pending = 'action';
			worker.postMessage({ action: { id: data.id, input: data.input } });
			timer = setTimeout(fail, 1500);
			return;
		}
		if (
			pending ||
			typeof data?.title !== 'string' ||
			!data.fields ||
			typeof data.fields !== 'object' ||
			!Array.isArray(data.interactions) ||
			data.interactions.length > 32
		)
			return fail();
		if (!worker) {
			if (typeof data?.source !== 'string' || data.source.length > 262144) return fail();
			if (data.surface !== 'text' && data.surface !== 'viewport') return fail();
			surface = data.surface;
			moduleUrl = URL.createObjectURL(new Blob([data.source], { type: 'text/javascript' }));
			const bootstrap = `
				const post = self.postMessage.bind(self);
				const listen = self.addEventListener.bind(self);
				const encode = JSON.stringify.bind(JSON);
				const decode = JSON.parse.bind(JSON);
				const slice = Function.call.bind(String.prototype.slice);
				const indexOf = Function.call.bind(String.prototype.indexOf);
				const exec = Function.call.bind(RegExp.prototype.exec);
				const getOwn = Object.getOwnPropertyDescriptor;
				const stackGetter = (getOwn(new Error(), 'stack') ?? getOwn(Error.prototype, 'stack'))?.get;
				const readStack = stackGetter
					? Function.call.bind(stackGetter)
					: (error) => getOwn(error, 'stack')?.value;
				for (const name of ['postMessage', 'Worker', 'SharedWorker', 'BroadcastChannel']) {
					for (let owner = self; owner; owner = Object.getPrototypeOf(owner)) {
						if (Object.hasOwn(owner, name)) Object.defineProperty(owner, name, { value: undefined, writable: false, configurable: false });
					}
				}
				const url = ${JSON.stringify(moduleUrl)};
				const editor = import(url);
				void editor.catch(() => {});
				function position(error) {
					try {
						const stack = readStack(error);
						if (typeof stack !== 'string' || stack.length > 8192) return null;
						const offset = indexOf(stack, url + ':');
						if (offset < 0) return null;
						const coordinates = exec(/^:(\\d{1,10}):(\\d{1,10})(?:[\\s)]|$)/, slice(stack, offset + url.length));
						return coordinates ? { line: +coordinates[1], column: +coordinates[2] } : null;
					} catch { return null; }
				}
				listen('message', async ({ data }) => {
					if (data.action) {
						try {
							const { action } = await editor;
							const request = { id: data.action.id, input: decode(data.action.input) };
							const result = encode(await action(request));
							post(typeof result === 'string' && result.length <= ${maxActionLength} ? result : null);
						} catch { post(null); }
						return;
					}
					try {
						const { default: render } = await editor;
						const result = await render(data);
						const payload = ${surface === 'viewport'} ? encode(result) : typeof result === 'string' ? slice(result, 0, 4096) : null;
						post(typeof payload === 'string' && payload.length <= 16384 ? payload : null);
					} catch (error) { post(position(error)); }
				});`;
			workerUrl = URL.createObjectURL(new Blob([bootstrap], { type: 'text/javascript' }));
			try {
				// An opaque-origin document can start a classic blob worker. The worker
				// imports the package module inside its inherited, network-free policy.
				worker = new Worker(workerUrl);
			} catch {
				return fail();
			}
			worker.onmessage = ({ data: result }) => {
				if (!pending) return fail();
				if (pending === 'action') {
					if (result !== null && (typeof result !== 'string' || result.length > maxActionLength))
						return fail();
					clearTimeout(timer);
					pending = undefined;
					port.postMessage({ kind: 'actionResult', result });
					return;
				}
				if (typeof result !== 'string') {
					const { line, column } = result ?? {};
					return fail(
						[line, column].every((n) => Number.isInteger(n) && n > 0 && n <= 0xffffffff)
							? { line, column }
							: undefined
					);
				}
				if (result.length > 16384) return fail();
				clearTimeout(timer);
				releaseSources();
				pending = undefined;
				if (surface === 'text') output.textContent = result;
				port.postMessage({ kind: 'rendered', frame: surface === 'viewport' ? result : null });
			};
			worker.onerror = () => fail();
		}
		pending = 'render';
		worker.postMessage({ title: data.title, fields: data.fields, interactions: data.interactions });
		// First paint includes loading the isolated worker and the package module.
		timer = setTimeout(fail, workerUrl ? 5000 : 1500);
	};
	port.postMessage('ready');
}

window.addEventListener('message', initialize);
