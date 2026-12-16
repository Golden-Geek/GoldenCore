<script lang="ts">
	import { onDestroy } from 'svelte';
	import type { ExtensionViewContent } from '../../../generated/extension_contracts/ExtensionViewContent';

	const {
		shellUrl,
		label,
		content
	}: { shellUrl: string; label: string; content: ExtensionViewContent } = $props();
	let port: MessagePort | undefined;
	let timeout: ReturnType<typeof setTimeout> | undefined;
	let ready = $state(false);
	let failed = $state(false);
	let sentSource = false;

	function close() {
		clearTimeout(timeout);
		port?.close();
	}
	function stop() {
		close();
		failed = true;
	}
	function connect(event: Event) {
		const frame =
			event.currentTarget instanceof HTMLIFrameElement ? event.currentTarget.contentWindow : null;
		if (!frame || port) return stop();
		const channel = new MessageChannel();
		port = channel.port1;
		port.onmessage = ({ data }) => {
			if (data !== 'ready' || ready) return stop();
			clearTimeout(timeout);
			ready = true;
		};
		timeout = setTimeout(stop, 5000);
		frame.postMessage('golden.extension-view', '*', [channel.port2]);
	}
	$effect(() => {
		if (!ready || failed) return;
		const { title, fields, source } = content;
		port?.postMessage({
			title,
			fields: $state.snapshot(fields),
			...(sentSource ? {} : { source })
		});
		sentSource = true;
	});
	onDestroy(close);
</script>

{#if failed}
	<p role="status">The isolated extension editor could not open.</p>
{:else}
	<iframe
		src={shellUrl}
		title={label}
		sandbox="allow-scripts"
		referrerpolicy="no-referrer"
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
