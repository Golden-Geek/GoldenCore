<script lang="ts">
	import { invoke } from '@tauri-apps/api/core';
	import { untrack } from 'svelte';
	import { hasDesktopHost } from '../../../../host/desktop';
	import { appState } from '../../../../store/workbench.svelte';
	import { sendSetParamIntent } from '../../../../store/ui-intents';
	import type { NodeInspectorComponentProps } from '../node-inspector-registry';
	import type { LocalAiModel as LocalModel } from '../../../../generated/extension_contracts/LocalAiModel';
	import ChatGptInspector from './ChatGptInspector.svelte';

	let { node, defaultHeader, defaultContent, defaultChildren }: NodeInspectorComponentProps =
		$props();
	const session = $derived(appState.session);
	const local = $derived(node.decl_id === 'lm_studio');
	const chatgpt = $derived(node.decl_id === 'chatgpt');
	const children = $derived(node.children.map((id) => session?.getNodeData(id)));
	const model = $derived(children.find((child) => child?.decl_id === 'model'));
	const param = $derived(model?.data.kind === 'parameter' ? model.data.param : null);
	const selected = $derived(param?.value.kind === 'str' ? param.value.value : '');
	const portNode = $derived(children.find((child) => child?.decl_id === 'port'));
	const portValue = $derived(
		portNode?.data.kind === 'parameter' ? portNode.data.param.value : null
	);
	const port = $derived(portValue?.kind === 'int' ? portValue.value : 1234);
	const sampling = $derived(children.find((child) => child?.decl_id === 'custom_sampling'));
	const customSampling = $derived(
		sampling?.data.kind === 'parameter' &&
			sampling.data.param.value.kind === 'bool' &&
			sampling.data.param.value.value
	);
	const samplingFields = new Set(['temperature', 'top_p', 'top_k', 'seed']);
	let models = $state<LocalModel[]>([]);
	const currentModel = $derived(models.find((item) => item.key === selected));
	let secret = $state('');
	let connected = $state(false);
	let busy = $state(false);
	let message = $state('');
	let error = $state('');
	let sequence = 0;
	const desktop = hasDesktopHost();

	async function refresh() {
		const current = ++sequence;
		models = [];
		message = '';
		error = '';
		busy = true;
		try {
			const results = await invoke<LocalModel[]>('lm_studio_models', { port });
			if (current !== sequence) return;
			models = results;
			if (!models.length)
				message = 'No language models found. Download one in LM Studio and refresh.';
		} catch (issue) {
			if (current === sequence) error = String(issue);
		} finally {
			if (current === sequence) busy = false;
		}
	}

	async function credentials(action: 'status' | 'store' | 'forget' | 'test') {
		const current = ++sequence;
		const request =
			action === 'store'
				? { action, secret }
				: action === 'test'
					? { action, model: selected }
					: { action };
		secret = '';
		busy = true;
		error = '';
		message = '';
		try {
			const present = await invoke<boolean>('ai_credentials', { provider: node.decl_id, request });
			if (current !== sequence) return;
			connected = present;
			if (action === 'test') message = 'Model access verified.';
		} catch (issue) {
			if (current === sequence) error = String(issue);
		} finally {
			if (current === sequence) busy = false;
		}
	}

	$effect(() => {
		const id = node.uuid;
		const serverPort = port;
		if (!desktop || !id || !serverPort || chatgpt) return;
		if (local) untrack(() => void refresh());
		else untrack(() => void credentials('status'));
		return () => {
			sequence++;
			secret = '';
			connected = false;
		};
	});

	async function choose(key: string) {
		if (!param || !model || (local && !models.some((item) => item.key === key))) return;
		if (
			!(await sendSetParamIntent(model.node_id, { kind: 'str', value: key }, param.event_behaviour))
		)
			error = 'Could not save the selected model.';
	}
</script>

{#snippet controls()}
	{@render defaultChildren?.('', (child) => {
		if ((local || chatgpt) && child.decl_id === 'model') return false;
		return !local || customSampling || !samplingFields.has(child.decl_id ?? '');
	})}
	<div class="connection">
		{#if !desktop}
			<span>Manage connections in the desktop app.</span>
		{:else if chatgpt}
			<ChatGptInspector {selected} {choose} />
		{:else if local}
			<select
				aria-label="LM Studio model"
				title={selected}
				disabled={busy || !models.length}
				value={selected}
				onchange={(event) => void choose(event.currentTarget.value)}>
				{#if !currentModel}
					<option disabled value={selected}
						>{selected ? selected + ' · unavailable' : 'Choose a model'}</option>
				{/if}
				{#each models as item (item.key)}
					<option value={item.key} title={item.key}
						>{item.name}{item.key !== selected && item.vision ? ' · Vision' : ''}{item.key !==
							selected && item.loaded
							? ' · Loaded'
							: ''}</option>
				{/each}
			</select>
			<div class="row">
				{#if currentModel}
					<span class="capabilities"
						>{currentModel.vision ? 'Vision' : 'Text only'}{currentModel.loaded
							? ' · Loaded'
							: ''}</span>
				{/if}
				<button disabled={busy} onclick={() => void refresh()}>Refresh</button>
			</div>
			{#if currentModel && !currentModel.vision}
				<span>Visual review needs a vision model.</span>
			{/if}
			{#if currentModel}
				<span
					>{currentModel.canSkipReasoning
						? 'Skip Reasoning can save tokens. Check the result for accuracy.'
						: 'Skip Reasoning has no effect on this model.'}</span>
			{/if}
		{:else}
			<div class="row">
				<input
					type="password"
					aria-label="API key"
					autocomplete="off"
					spellcheck="false"
					placeholder={connected ? 'Key saved · enter replacement' : 'API key'}
					bind:value={secret}
					disabled={busy} />
				<button onclick={() => void credentials('store')} disabled={busy || !secret.trim()}
					>Save key</button>
			</div>
			{#if connected}
				<div class="row">
					<button onclick={() => void credentials('test')} disabled={busy || !selected.trim()}
						>Test connection</button>
					<button onclick={() => void credentials('forget')} disabled={busy}>Forget key</button>
				</div>
			{/if}
		{/if}
		{#if error}<span role="alert">{error}</span>
		{:else if message || busy}<span role="status">{busy ? 'Connecting…' : message}</span>{/if}
	</div>
{/snippet}

{@render defaultHeader?.()}
{@render defaultContent?.(controls)}

<style>
	.connection {
		display: grid;
		grid-template-columns: minmax(0, 1fr);
		overflow-wrap: anywhere;
		gap: 0.4rem;
		padding: 0.45rem;
		font-size: 0.8rem;
	}
	.row {
		display: flex;
		align-items: center;
		gap: 0.35rem;
		flex-wrap: wrap;
	}
	.capabilities {
		flex: 1;
		font-size: 0.72rem;
	}
	input {
		flex: 1;
		min-width: 7rem;
	}
	select {
		width: 100%;
		min-width: 0;
		text-overflow: ellipsis;
		color: inherit;
		font-size: inherit;
	}
	input,
	button {
		background: var(--bg-color-secondary, #31343a);
		color: inherit;
		border: 1px solid #ffffff24;
		border-radius: 0.22rem;
		padding: 0.3rem;
		font: inherit;
	}
	button:enabled {
		cursor: pointer;
	}
	button:disabled {
		opacity: 0.55;
	}
	[role='alert'] {
		color: #ffb397;
	}
</style>
