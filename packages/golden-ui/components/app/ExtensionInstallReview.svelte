<script lang="ts">
	import { onMount } from 'svelte';
	import type { InstallPlanReview } from '../../generated/extension_contracts/InstallPlanReview';
	import type { InstallAction } from '../../generated/extension_contracts/InstallAction';
	import type { ExtensionManagerRequest } from '../../generated/extension_contracts/ExtensionManagerRequest';
	import type { PermissionScope } from '../../generated/extension_contracts/PermissionScope';
	import {
		choice,
		decide,
		formatSize,
		granted,
		permissions,
		reviewTree,
		type Branch,
		type Commit
	} from './installation-review';

	const {
		review,
		stale,
		commit,
		revise,
		cancel,
		permissionLabel
	}: {
		review: InstallPlanReview;
		stale: boolean;
		commit: (request: Commit) => void;
		revise: (request: Extract<ExtensionManagerRequest, { kind: 'reviseInstall' }>) => void;
		cancel: () => void;
		permissionLabel: (scope: PermissionScope) => string;
	} = $props();

	const actions: Record<InstallAction, string> = {
		reuse: 'Reuse',
		enable: 'Enable',
		install: 'Install',
		changeVersion: 'Change version',
		disable: 'Disable',
		remove: 'Remove'
	};
	let selected = $state<string[]>([]);
	let now = $state(Date.now());
	const tree = $derived(reviewTree(review));
	const decision = $derived(decide(review, selected));
	const expired = $derived(now >= Number(review.expiresAtMs));
	const changes = $derived(review.items.filter((i) => i.action !== 'reuse').length);

	onMount(() => {
		const timer = setInterval(() => (now = Date.now()), 1000);
		return () => clearInterval(timer);
	});

	function toggle(key: string) {
		selected = selected.includes(key)
			? selected.filter((value) => value !== key)
			: [...selected, key];
	}
</script>

<section aria-label="Review installation">
	<header>
		<h3>Review {tree[0]?.item.name ?? review.target}</h3>
		<p>
			{review.items.length}
			{review.items.length === 1 ? 'package' : 'packages'} · {changes} to change · {review.items
				.length - changes} to reuse
		</p>
	</header>
	<p>
		Each approval applies to the exact archive shown. Leave optional permissions unchecked to
		continue without them.
	</p>
	{@render branches(tree)}
	<div class="consent">
		{#if stale || expired}
			<span role="alert"
				>{expired ? 'This review expired.' : 'The installation changed.'} Start a new review.</span>
		{:else if decision.missing}
			<span role="status"
				>{decision.missing} required {decision.missing === 1 ? 'approval' : 'approvals'} remaining</span>
		{:else}
			<span>Ready to apply the complete selection</span>
		{/if}
		<button class="extension-action" type="button" onclick={cancel}>Decline</button>
		<button
			class="extension-action primary"
			type="button"
			disabled={stale || expired || !decision.request}
			onclick={() => decision.request && commit(decision.request)}>Install and enable</button>
	</div>
</section>

{#snippet branches(nodes: Branch[])}
	{#each nodes as node (node.item.selection.package)}
		{@const item = node.item}
		{@const id = item.selection.package}
		{@const parents = Object.entries(item.requiredBy)}
		{@const origin = item.provenance}
		{@const helper = review.helpers.find((h) => h.selection.package === id)?.target}
		<details open>
			<summary>
				<strong>{item.name}</strong> · {actions[item.action]} ·
				{#if item.previousVersion && item.action === 'changeVersion'}{item.previousVersion} →
				{/if}{item.version}
				<small> · {formatSize(item.archiveBytes)}{item.direct ? ' · Direct' : ''}</small>
			</summary>
			<div class="package">
				<div>
					{id}{#if id === review.target}
						· Requested{/if}
				</div>
				{#if parents.length}
					<div>Required by {parents.map(([parent, range]) => parent + ' ' + range).join(', ')}</div>
				{/if}
				{#if origin.kind === 'official'}
					<div>Official · {origin.publisher} · {origin.repository}</div>
				{:else}
					<div class="caution">
						{origin.kind === 'git' ? origin.url : 'Local file'} · Unverified publisher
					</div>
				{/if}
				{#if item.action === 'changeVersion' && item.previousVersion === item.version}
					<div class="caution">
						Different archive at the same version. Review the digest and permissions again.
					</div>
				{/if}
				<small>SHA-256 · {item.selection.digest}</small>
				{#each item.optional as edge (edge.id)}
					{@const included = review.items.some(
						(i) => i.selection.package === edge.id && Object.hasOwn(i.requiredBy, id)
					)}
					<label>
						<input
							type="checkbox"
							checked={included}
							disabled={stale || expired}
							onchange={() =>
								revise({
									kind: 'reviseInstall',
									plan: review.plan,
									revision: {
										kind: 'optional',
										consumer: id,
										package: edge.id,
										selected: !included
									}
								})} />
						Include optional dependency {edge.id}
						{edge.range} · {edge.source.kind === 'git' ? edge.source.url : 'Official lookup'}
					</label>
				{/each}
				{#if item.manuallyDisabled}
					<label
						><input
							type="checkbox"
							checked={selected.includes(choice(item))}
							onchange={() => toggle(choice(item))} />
						Re-enable {id} · Previously disabled · Required</label>
				{/if}
				{#each permissions(review, item) as need (choice(item, need))}
					{@const key = choice(item, need)}
					{@const approved = granted(item, need)}
					{#if need.kind === 'nativeHelper' && helper}
						<div class="caution">
							<strong>Native code runs outside the sandbox with your account’s privileges.</strong>
							<p>{helper.os} · {helper.arch} · {helper.variant}</p>
							{#each [helper.executable, ...helper.dependencies] as file}
								<div>{file.path} · {formatSize(file.bytes)} · SHA-256 {file.sha256}</div>
							{/each}
						</div>
					{:else if need.kind === 'aiGeneration'}
						<p>Prompts may contain project information and incur provider charges.</p>
					{/if}
					<label>
						<input
							type="checkbox"
							checked={approved || selected.includes(key)}
							disabled={approved}
							onchange={() => toggle(key)} />
						{need.kind === 'nativeHelper'
							? 'Trust native executable · ' + need.scope
							: permissionLabel(need)}
						· {need.required ? 'Required' : 'Optional'}{approved ? ' · Already approved' : ''}
					</label>
				{:else}
					<small>No permissions requested</small>
				{/each}
			</div>
			{#if node.children.length}
				<div class="children">{@render branches(node.children)}</div>
			{/if}
		</details>
	{/each}
{/snippet}

<style>
	section {
		max-inline-size: 64rem;
		margin-inline: auto;
		overflow-wrap: anywhere;
		font-size: 0.86rem;
	}
	header,
	.consent {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0.65rem;
	}
	h3 {
		font-size: 1.1rem;
		margin: 0;
	}
	header p,
	small,
	section > p {
		color: var(--extension-muted);
	}
	p {
		margin: 0.45rem 0;
	}
	details {
		margin-block: 0.7rem;
		border: 1px solid var(--extension-border);
		border-radius: 0.5rem;
	}
	summary {
		padding: 0.65rem;
		cursor: pointer;
		background: rgb(from var(--gc-color-text) r g b / 4%);
	}
	.package {
		display: grid;
		gap: 0.3rem;
		padding: 0.7rem 1rem;
	}
	.children {
		margin-inline: min(1.3rem, 3%) 0.5rem;
	}
	.children .children .children .children {
		margin-inline: 0;
	}
	.caution {
		color: var(--gc-color-text);
		padding-inline-start: 0.55rem;
		border-inline-start: 3px solid #eaa84c;
	}
	input {
		accent-color: var(--gc-color-focus);
	}
	label {
		display: flex;
		align-items: center;
		gap: 0.4rem;
		padding-block: 0.2rem;
	}
	.consent {
		position: sticky;
		inset-block-end: -1.25rem;
		padding-block: 0.8rem;
		border-block-start: 1px solid var(--extension-border);
		background: var(--gc-color-panel);
	}
	.consent span {
		margin-inline-end: auto;
	}
</style>
