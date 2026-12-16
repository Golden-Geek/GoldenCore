import type { ExtensionViewRequest } from '../../../generated/extension_contracts/ExtensionViewRequest';
import type { ExtensionViewportGestureRequest } from '../../../generated/extension_contracts/ExtensionViewportGestureRequest';
import type { ViewPoint } from '../../viewport/geometry';

type Send = (request: ExtensionViewportGestureRequest) => Promise<void>;

/** Serializes admission, the latest pointer sample, and release on the owning connection. */
export function startViewportEdit(
	send: Send,
	view: ExtensionViewRequest,
	tool: string,
	onFailure: (error: unknown) => void,
	onClose: () => void
) {
	const gesture = crypto.randomUUID();
	let pending: ViewPoint | undefined;
	let ending = false;
	let closed = false;
	let running = true;

	async function drain() {
		try {
			while (pending) {
				const point = pending;
				pending = undefined;
				await send({ phase: 'update', gesture, ...point });
			}
		} catch (error) {
			pending = undefined;
			ending = true;
			onFailure(error);
		} finally {
			if (ending) {
				closed = true;
				try {
					await send({ phase: 'end', gesture });
				} catch (error) {
					onFailure(error);
				} finally {
					onClose();
				}
			}
			running = false;
		}
	}

	async function begin() {
		try {
			await send({ phase: 'begin', gesture, view, tool });
		} catch (error) {
			closed = true;
			onFailure(error);
			onClose();
			return;
		}
		await drain();
	}

	function flush() {
		if (running || closed) return;
		running = true;
		void drain();
	}

	void begin();
	return {
		update(point: ViewPoint) {
			if (ending || closed) return;
			pending = point;
			flush();
		},
		finish(cancelled: boolean) {
			if (closed) return;
			ending = true;
			if (cancelled) pending = undefined;
			flush();
		}
	};
}
