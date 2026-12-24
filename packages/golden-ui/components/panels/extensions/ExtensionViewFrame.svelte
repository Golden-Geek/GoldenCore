<script lang="ts">
	import { onDestroy, untrack } from 'svelte';
	import type { ExtensionViewContent } from '../../../generated/extension_contracts/ExtensionViewContent';
	import type { ExtensionViewPosition } from '../../../generated/extension_contracts/ExtensionViewPosition';
	import type { ExtensionViewportFrame } from '../../../generated/extension_contracts/ExtensionViewportFrame';
	import type { ExtensionViewSurface } from '../../../generated/extension_contracts/ExtensionViewSurface';
	import type { ExtensionViewportDelivery } from '../../../generated/extension_contracts/ExtensionViewportDelivery';
	import type { ExtensionViewportInput } from '../../../generated/extension_contracts/ExtensionViewportInput';
	import { createViewportInputQueue, readViewportFrame } from './viewport-presentation';

	const {
		shellUrl,
		label,
		rendererKey,
		content,
		surface = 'text',
		onFrame,
		onFailure
	}: {
		shellUrl: string;
		label: string;
		rendererKey: string;
		content: ExtensionViewContent;
		surface?: ExtensionViewSurface;
		onFrame?(frame: ExtensionViewportFrame): void;
		onFailure?(position: ExtensionViewPosition | undefined, key: string): void;
	} = $props();
	const attachedKey = untrack(() => rendererKey);
	let port: MessagePort | undefined;
	let timeout: ReturnType<typeof setTimeout> | undefined;
	let ready = false;
	let failed = $state(false);
	let sentSource = false;
	let busy = false;
	let painted = false;
	let closed = false;
	let action:
		| {
				id: string;
				input: string;
				sent: boolean;
				resolve(result: unknown): void;
				reject(error: Error): void;
		  }
		| undefined;
	const maxActionLength = 262144;
	let latest: ExtensionViewContent | undefined;
	let dirty = false;
	const input = createViewportInputQueue();

	function close() {
		closed = true;
		action?.reject(new Error('The extension editor is unavailable.'));
		action = undefined;
		clearTimeout(timeout);
		port?.close();
		input.clear();
	}
	function stop(position?: ExtensionViewPosition) {
		close();
		failed = true;
		onFailure?.(position, attachedKey);
	}
	function flush() {
		if (!ready || closed || busy || !port || !latest) return;
		if (painted && action) {
			action.sent = true;
			busy = true;
			port.postMessage({ kind: 'action', id: action.id, input: action.input });
			timeout = setTimeout(stop, 2500);
			return;
		}
		const interactions = input.take();
		if (!dirty && interactions.length === 0) return;
		const { title, fields, source } = latest;
		busy = true;
		dirty = false;
		port.postMessage({ title, fields, interactions, ...(sentSource ? {} : { source, surface }) });
		timeout = setTimeout(stop, sentSource ? 2500 : 6500);
		sentSource = true;
	}
	export async function invokeAction(id: string, value: unknown): Promise<unknown> {
		if (closed || surface !== 'text' || action)
			throw new Error('The extension editor is busy or unavailable.');
		const input = JSON.stringify(value);
		if (
			id.length === 0 ||
			id.length > 64 ||
			input === undefined ||
			input.length > maxActionLength
		) {
			throw new Error('The extension action exceeds its input limits.');
		}
		return new Promise((resolve, reject) => {
			action = { id, input, sent: false, resolve, reject };
			flush();
		});
	}
	export function sendInput(
		sample: ExtensionViewportInput,
		delivery: ExtensionViewportDelivery
	): boolean {
		if (!ready || failed || surface !== 'viewport' || !input.push(sample, delivery)) return false;
		flush();
		return true;
	}
	function connect(event: Event) {
		const frame =
			event.currentTarget instanceof HTMLIFrameElement ? event.currentTarget.contentWindow : null;
		if (!frame || port) return stop();
		const channel = new MessageChannel();
		port = channel.port1;
		port.onmessage = ({ data }) => {
			clearTimeout(timeout);
			if (!ready && data === 'ready') {
				ready = true;
				flush();
				return;
			}
			if (ready && busy && data?.kind === 'failure') {
				const { line, column } = data.position ?? {};
				return stop(
					[line, column].every((n) => Number.isInteger(n) && n > 0 && n <= 0xffffffff)
						? { line, column }
						: undefined
				);
			}
			if (!ready || !busy) return stop();
			if (action?.sent) {
				if (data?.kind !== 'actionResult') return stop();
				const current = action;
				action = undefined;
				busy = false;
				try {
					if (typeof data.result !== 'string' || data.result.length > maxActionLength) {
						throw new Error('The extension action did not return a valid result.');
					}
					current.resolve(JSON.parse(data.result));
				} catch (error) {
					current.reject(error instanceof Error ? error : new Error(String(error)));
				}
				flush();
				return;
			}
			if (data?.kind !== 'rendered') return stop();
			busy = false;
			painted = true;
			if (surface === 'viewport') {
				const frame = typeof data.frame === 'string' ? readViewportFrame(data.frame) : null;
				if (!frame) return stop();
				onFrame?.(frame);
			}
			flush();
		};
		timeout = setTimeout(stop, 5000);
		frame.postMessage('golden.extension-view', '*', [channel.port2]);
	}
	$effect(() => {
		latest = { ...content, fields: $state.snapshot(content.fields) };
		dirty = true;
		untrack(flush);
	});
	onDestroy(close);
</script>

{#if failed && surface === 'text'}
	<p role="status">The isolated extension editor could not open.</p>
{:else if !failed}
	<iframe
		src={shellUrl}
		title={label}
		sandbox="allow-scripts"
		referrerpolicy="no-referrer"
		hidden={surface === 'viewport'}
		onload={connect}
		onerror={() => stop()}></iframe>
{/if}

<style>
	iframe {
		border: 0;
		inline-size: 100%;
		block-size: 100%;
	}
</style>
