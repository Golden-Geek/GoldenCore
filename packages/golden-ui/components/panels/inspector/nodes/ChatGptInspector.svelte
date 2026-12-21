<script lang="ts">
	import { invoke } from '@tauri-apps/api/core';
	import { onMount } from 'svelte';
	import type { ChatGptAction } from '../../../../generated/extension_contracts/ChatGptAction';
	import type { ChatGptStatus } from '../../../../generated/extension_contracts/ChatGptStatus';

	let { selected, choose }: { selected: string; choose: (slug: string) => Promise<void> } =
		$props();
	let accountStatus = $state<ChatGptStatus | null>(null);
	let pending = $state<ChatGptAction['action'] | null>(null);
	let issue = $state('');
	let welcome: HTMLDialogElement;
	let sequence = 0;
	const request = (request: ChatGptAction) => invoke<ChatGptStatus>('chatgpt_account', { request });

	async function run(action: ChatGptAction) {
		const current = ++sequence;
		pending = action.action;
		issue = '';
		try {
			const reply = await request(action);
			if (current !== sequence || action.action === 'usage') return;
			accountStatus = reply;
			if (reply.welcome) welcome.showModal();
			if (reply.active && action.action !== 'models' && !reply.warning) {
				pending = 'models';
				const catalog = await request({ action: 'models' });
				if (current !== sequence) return;
				accountStatus = catalog;
			}
			if (accountStatus.active && !accountStatus.models.length && !accountStatus.warning)
				issue = 'No models available for this account.';
		} catch (error) {
			if (current === sequence) issue = String(error);
		} finally {
			if (current === sequence) pending = null;
		}
	}

	onMount(() => {
		void run({ action: 'status' });
		return () => {
			sequence++;
			if (pending === 'signIn') void request({ action: 'cancel' }).catch(() => undefined);
		};
	});

	function selectAccount(account: string) {
		const saved = accountStatus?.accounts.find((item) => item.id === account);
		if (saved) void run({ action: saved.connected ? 'select' : 'signIn', account });
	}
</script>

{#if accountStatus?.accounts.length}
	<label
		>Account
		<select
			disabled={!!pending}
			value={accountStatus.active ?? ''}
			onchange={(event) => selectAccount(event.currentTarget.value)}>
			{#if !accountStatus.active}<option disabled value="">Choose an account</option>{/if}
			{#each accountStatus.accounts as account (account.id)}
				<option value={account.id}
					>{account.label}{account.connected ? '' : ' · Signed out'}</option>
			{/each}
		</select>
	</label>
{/if}
{#if accountStatus?.active}
	<label
		>Model
		<select
			disabled={!!pending || !accountStatus.models.length}
			value={selected}
			onchange={(event) => void choose(event.currentTarget.value)}>
			{#if !accountStatus.models.some((model) => model.slug === selected)}
				<option disabled value={selected}
					>{selected ? selected + ' · unavailable' : 'Choose a model'}</option>
			{/if}
			{#each accountStatus.models as model (model.slug)}
				<option value={model.slug} title={model.slug}>{model.name}</option>
			{/each}
		</select>
	</label>
	<div class="actions">
		<span>Using ChatGPT plan</span>
		<button disabled={!!pending} onclick={() => void run({ action: 'usage' })}>Manage usage</button>
	</div>
	<div class="actions">
		<button disabled={!!pending} onclick={() => void run({ action: 'models' })}>Refresh</button>
		<button
			disabled={!!pending}
			onclick={() => void run({ action: 'signIn', account: accountStatus!.active })}
			>Reconnect</button>
		<button
			disabled={!!pending}
			onclick={() => void run({ action: 'signOut', account: accountStatus!.active! })}
			>Sign out</button>
	</div>
{:else}
	<span>Use your ChatGPT plan or credits for generation.</span>
{/if}
{#if pending === 'signIn'}
	<span role="status">Complete sign-in in your browser.</span>
	<button onclick={() => void run({ action: 'cancel' })}>Cancel sign-in</button>
{:else}
	<button
		class="connect"
		disabled={!!pending}
		onclick={() => void run({ action: 'signIn', account: null })}>
		Continue with ChatGPT
	</button>
	{#if pending === 'models'}<span role="status">Checking model access…</span>{/if}
{/if}
{#if issue || accountStatus?.warning}<span role="alert">{issue || accountStatus?.warning}</span
	>{/if}
<dialog bind:this={welcome} aria-label="ChatGPT connected">
	<strong>ChatGPT connected</strong>
	<p>
		When you select ChatGPT as your provider, generation uses your ChatGPT plan or credits. You can
		manage usage in ChatGPT settings.
	</p>
	<div class="actions">
		<button onclick={() => void run({ action: 'usage' })} disabled={!!pending}>Manage usage</button>
		<button onclick={() => welcome.close()}>Continue</button>
	</div>
</dialog>

<style>
	label {
		display: grid;
		grid-template-columns: minmax(0, 1fr);
		gap: 0.2rem;
	}
	select {
		min-width: 0;
		color: inherit;
		font-size: inherit;
		text-overflow: ellipsis;
	}
	.actions {
		display: flex;
		flex-wrap: wrap;
		gap: 0.3rem;
		align-items: center;
		justify-content: space-between;
	}
	button {
		border-radius: 0.3rem;
		padding: 0.35rem;
		background: var(--gc-color-dropdown-bg);
		font-size: 0.72rem;
	}
	button.connect {
		background: white;
		color: #111;
		font-weight: 600;
		padding: 0.5rem;
	}
	button:disabled {
		opacity: 0.55;
	}
	[role='alert'] {
		color: #ffb397;
	}
	dialog {
		width: min(21rem, 85vw);
		color: inherit;
		background: var(--gc-color-dropdown-bg);
		border: 1px solid #ffffff24;
		border-radius: 0.5rem;
	}
	dialog::backdrop {
		background: #0007;
	}
</style>
