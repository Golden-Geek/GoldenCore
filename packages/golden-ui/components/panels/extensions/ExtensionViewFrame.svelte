<script lang="ts">
	import { onDestroy, untrack } from 'svelte';
	import type { ExtensionViewContent } from '../../../generated/extension_contracts/ExtensionViewContent';
	import type { ExtensionViewportFrame } from '../../../generated/extension_contracts/ExtensionViewportFrame';
	import type { ExtensionViewSurface } from '../../../generated/extension_contracts/ExtensionViewSurface';
	import type { ExtensionViewportDelivery } from '../../../generated/extension_contracts/ExtensionViewportDelivery';
	import type { ExtensionViewportInput } from '../../../generated/extension_contracts/ExtensionViewportInput';
	import { createViewportInputQueue, readViewportFrame } from './viewport-presentation';

	const {
		shellUrl,
		label,
		content,
		surface = 'text',
		onFrame,
		onFailure
	}: {
		shellUrl: string;
		label: string;
		content: ExtensionViewContent;
		surface?: ExtensionViewSurface;
		onFrame?(frame: ExtensionViewportFrame): void;
		onFailure?(): void;
	} = $props();
	let port: MessagePort | undefined;
	let timeout: ReturnType<typeof setTimeout> | undefined;
	let ready = false;
	let failed = $state(false);
	let sentSource = false;
	let busy = false;
	let latest: ExtensionViewContent | undefined;
	let dirty = false;
	const input = createViewportInputQueue();

	function close() {
		clearTimeout(timeout);
		port?.close();
		input.clear();
	}
	function stop() {
		close();
		failed = true;
		onFailure?.();
	}
	function flush() {
		if (!ready || failed || busy || !port || !latest) return;
		const interactions = input.take();
		if (!dirty && interactions.length === 0) return;
		const { title, fields, source } = latest;
		busy = true;
		dirty = false;
		port.postMessage({ title, fields, interactions, ...(sentSource ? {} : { source, surface }) });
		timeout = setTimeout(stop, sentSource ? 2500 : 6500);
		sentSource = true;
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
			if (!ready || !busy || data?.kind !== 'rendered') return stop();
			busy = false;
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
		onerror={stop}></iframe>
{/if}

<style>
	iframe {
		border: 0;
		inline-size: 100%;
		block-size: 100%;
	}
</style>
