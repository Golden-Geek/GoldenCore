import type { ExtensionViewRequest } from '../../../generated/extension_contracts/ExtensionViewRequest';
import type { ExtensionViewportGestureRequest } from '../../../generated/extension_contracts/ExtensionViewportGestureRequest';
import type { ExtensionViewportPointer } from '../../../generated/extension_contracts/ExtensionViewportPointer';
import type { ExtensionViewportSample } from '../../../generated/extension_contracts/ExtensionViewportSample';

/** Keep one transport request and one latest sample, even during a dense pointer move. */
export function startViewportPointer(
	sendGesture: (request: ExtensionViewportGestureRequest) => Promise<void>,
	view: ExtensionViewRequest,
	tool: string,
	initial: ExtensionViewportSample,
	onFailure: (error: unknown) => void
) {
	const gesture = crypto.randomUUID();
	const send = (input: ExtensionViewportPointer) => sendGesture({ phase: 'pointer', view, tool, gesture, input });
	let last = initial;
	let pending: ExtensionViewportSample | undefined;
	let ending: 'end' | 'cancel' | undefined;
	let running = true;
	let closed = false;
	const heartbeat = setInterval(() => update(last), 200);

	async function drain() {
		try {
			while (!ending && pending) {
				const sample = pending;
				pending = undefined;
				await send({ phase: 'move', sample });
			}
		} catch (error) {
			ending = 'cancel';
			onFailure(error);
		} finally {
			if (ending) {
				closed = true;
				clearInterval(heartbeat);
				try {
					await send({ phase: ending });
				} catch {
					// The host also retires abandoned input with the connection or heartbeat.
				}
			}
			running = false;
		}
	}

	async function begin() {
		try {
			await send({ phase: 'begin', sample: initial });
		} catch (error) {
			ending = 'cancel';
			onFailure(error);
		}
		await drain();
	}

	function flush() {
		if (running || closed) return;
		running = true;
		void drain();
	}

	function update(sample: ExtensionViewportSample) {
		if (ending || closed) return;
		last = sample;
		pending = sample;
		flush();
	}

	void begin();
	return {
		update,
		finish(cancelled: boolean) {
			if (closed) return;
			ending = cancelled ? 'cancel' : 'end';
			clearInterval(heartbeat);
			flush();
		}
	};
}
