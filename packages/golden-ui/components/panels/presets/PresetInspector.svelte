<script lang="ts">
	import type { UiPresetOptionValue } from '../../../generated/rust_protocol/UiPresetOptionValue';
	import { appState } from '../../../store/workbench.svelte';
	import type { NodeInspectorComponentProps } from '../inspector/node-inspector-registry';
	import {
		isPresetMember,
		presetAncestor,
		presetChildren,
		PRESET_GROUP_TYPE,
		PRESET_TYPE
	} from './preset-model';
	import { currentPresetProject, editPreset, inspectPreset } from './preset-operations';

	let {
		node,
		level,
		collapsed,
		defaultHeader,
		defaultContent,
		defaultChildren
	}: NodeInspectorComponentProps = $props();
	const session = $derived(appState.session);
	const graph = $derived(session?.graph.state ?? null);
	const preset = $derived(node.node_type === PRESET_TYPE ? node.uuid : null);
	const project = $derived(session?.projectGeneration ?? null);
	const group = $derived(presetAncestor(graph, node, PRESET_GROUP_TYPE));
	const memberFolder = $derived(
		presetChildren(graph, group).find((child) => child.decl_id === 'members')
	);
	const members = $derived(presetChildren(graph, memberFolder).filter(isPresetMember));
	let memberSelection = $state<{ preset: string; project: number | null; member: string } | null>(
		null
	);
	const selectedMember = $derived(
		memberSelection?.preset === preset && memberSelection.project === project
			? memberSelection.member
			: ''
	);
	const member = $derived(
		preset ? members.find((item) => item.uuid === selectedMember)?.uuid : node.uuid
	);
	let options = $state.raw<UiPresetOptionValue[]>([]);
	let error = $state('');
	let pending = $state(false);
	let revision = $state(0);
	const canEdit = $derived(session?.status === 'connected' && !session.loading.visible && !pending);
	const missingProviderOptions = $derived(
		options.filter((option) => option.option.kind === 'provider' && option.origin === null)
	);

	$effect(() => {
		const owner = session;
		const memberId = member;
		const presetId = preset;
		const generation = owner?.projectGeneration ?? null;
		void owner?.currentHistoryStateId;
		void owner?.snapshotGeneration;
		void revision;
		options = [];
		error = '';
		let cancelled = false;
		if (
			level === 0 &&
			!collapsed &&
			owner?.status === 'connected' &&
			!owner.loading.visible &&
			memberId
		) {
			void inspectPreset<'memberOptions'>(owner, {
				kind: 'memberOptions',
				member: memberId,
				preset: presetId
			}).then(
				(result) => {
					if (!cancelled && currentPresetProject(owner, generation)) options = result.options;
				},
				(issue) => {
					if (!cancelled && currentPresetProject(owner, generation)) error = message(issue);
				}
			);
		}
		return () => {
			cancelled = true;
		};
	});

	function message(issue: unknown) {
		return issue instanceof Error ? issue.message : String(issue);
	}

	async function apply(option: UiPresetOptionValue) {
		const owner = session;
		const memberId = member;
		const presetId = preset;
		const generation = owner?.projectGeneration ?? null;
		const identity = node.uuid;
		if (!owner || !memberId || !canEdit) return;
		pending = true;
		error = '';
		try {
			await editPreset(owner, {
				kind: 'setMemberOption',
				member: memberId,
				preset: presetId,
				option: option.option,
				value: presetId && option.origin === presetId ? null : option.value
			});
			if (currentPresetProject(owner, generation) && node.uuid === identity) revision += 1;
		} catch (issue) {
			if (currentPresetProject(owner, generation) && node.uuid === identity) error = message(issue);
		} finally {
			pending = false;
		}
	}
</script>

{@render defaultHeader?.()}
{#if !collapsed}
	{@render defaultChildren?.()}
{/if}
{#if level === 0 && (preset || missingProviderOptions.length || error)}
	{@render defaultContent?.(optionsContent)}
{/if}

{#snippet optionsContent()}
	<div class="options">
		{#if preset && members.length}
			<label>
				Member overrides
				<select
					value={selectedMember}
					aria-label="Member overrides"
					disabled={pending}
					onchange={(event) => {
						if (preset) memberSelection = { preset, project, member: event.currentTarget.value };
					}}>
					<option value="">Choose member</option>
					{#each members as item (item.uuid)}<option value={item.uuid}>{item.meta.label}</option
						>{/each}
				</select>
			</label>
			{#each options as option}
				{@const locallyOverridden = option.origin === preset}
				<div class="option">
					<span>{option.label}</span>
					{#if !locallyOverridden}
						<small
							>{option.origin
								? `From ${graph?.nodesById.getByUuid(option.origin)?.meta.label ?? 'ancestor'}`
								: 'Provider default'}</small>
					{/if}
					<button
						type="button"
						disabled={!canEdit}
						onclick={() => apply(option)}
						aria-label={`${locallyOverridden ? 'Use inherited' : 'Override'} ${option.label}`}>
						{locallyOverridden ? 'Use inherited' : 'Override'}
					</button>
				</div>
			{/each}
		{:else if !preset}
			{#each missingProviderOptions as option}
				<button type="button" disabled={!canEdit} onclick={() => apply(option)}
					>Add {option.label} setting</button>
			{/each}
		{/if}
		{#if error}<p role="alert">{error}</p>{/if}
	</div>
{/snippet}

<style>
	.options {
		display: grid;
		gap: 0.3rem;
		padding: 0.35rem 0.6rem;
		font-size: 0.8rem;
	}
	.options label,
	.option {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0.4rem;
	}
	.option button {
		margin-inline-start: auto;
	}
	small {
		opacity: 0.76;
	}
	select,
	button {
		font: inherit;
		color: inherit;
		padding: 0.14rem 0.35rem;
		background: var(--gc-color-control-bg, #303541);
		border: 1px solid var(--gc-color-divider, #555);
		border-radius: 0.25rem;
	}
	button:not(:disabled),
	select:not(:disabled) {
		cursor: pointer;
	}
	p {
		margin: 0;
		color: var(--gc-color-warning, #f7bd63);
	}
</style>
