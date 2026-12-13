<script lang="ts">
	import type { UiPresetCaptureMode } from '../../../generated/rust_protocol/UiPresetCaptureMode';
	import type { UiPresetSlot } from '../../../generated/rust_protocol/UiPresetSlot';
	import type { UiPresetSlotChoice } from '../../../generated/rust_protocol/UiPresetSlotChoice';
	import type { WorkbenchSession } from '../../../store/workbench.svelte';
	import type { UiNodeDto } from '../../../types';
	import { currentPresetProject, inspectPreset } from './preset-operations';

	type ManualSelection = Extract<UiPresetCaptureMode, { kind: 'manualSelection' }>;
	type SlotPage = {
		rows: UiPresetSlotChoice[];
		next: number | null;
		pending: boolean;
		issue: string;
	};

	let { session, preset, members, disabled, onCapture, onClose } = $props<{
		session: WorkbenchSession;
		preset: string;
		members: UiNodeDto[];
		disabled: boolean;
		onCapture: (mode: ManualSelection) => void;
		onClose: () => void;
	}>();

	let selectedMembers = $state<string[]>([]);
	let selectedSlots = $state<UiPresetSlot[]>([]);
	let pages = $state<Record<string, SlotPage>>({});
	let memberIds = $derived(new Set(members.map((member: UiNodeDto) => member.uuid)));
	let selection = $derived<ManualSelection>({
		kind: 'manualSelection',
		members: selectedMembers.filter((id) => memberIds.has(id)),
		slots: selectedSlots.filter((slot) => memberIds.has(slot.member))
	});

	const slotIs = (slot: UiPresetSlot, member: string, choice: UiPresetSlotChoice) =>
		slot.member === member &&
		slot.target.node === choice.target.node &&
		slot.target.aspect === choice.target.aspect;

	function toggleMember(member: string, checked: boolean) {
		selectedMembers = checked
			? [...selectedMembers, member]
			: selectedMembers.filter((id) => id !== member);
	}

	function toggleSlot(member: string, choice: UiPresetSlotChoice, checked: boolean) {
		selectedSlots = checked
			? [...selectedSlots, { member, target: choice.target }]
			: selectedSlots.filter((slot) => !slotIs(slot, member, choice));
	}

	async function loadSlots(member: string, offset: number) {
		const previous = pages[member];
		if (previous?.pending) return;
		const owner = session;
		const generation = owner.projectGeneration;
		const selected = preset;
		pages[member] = { rows: previous?.rows ?? [], next: null, pending: true, issue: '' };
		try {
			const page = await inspectPreset<'slots'>(owner, {
				kind: 'slots',
				preset: selected,
				member,
				offset,
				limit: 50
			});
			if (!currentPresetProject(owner, generation) || preset !== selected) return;
			pages[member] = {
				rows: [...(previous?.rows ?? []), ...page.rows],
				next: page.next,
				pending: false,
				issue: ''
			};
		} catch (error) {
			if (!currentPresetProject(owner, generation) || preset !== selected) return;
			pages[member] = {
				rows: previous?.rows ?? [],
				next: offset,
				pending: false,
				issue: String(error instanceof Error ? error.message : error)
			};
		}
	}
</script>

<fieldset {disabled}>
	<legend>Manual capture</legend>
	<div class="choices">
		{#each members as member (member.uuid)}
			{@const page = pages[member.uuid]}
			<label>
				<input
					type="checkbox"
					checked={selectedMembers.includes(member.uuid)}
					onchange={(event) => toggleMember(member.uuid, event.currentTarget.checked)} />
				{member.meta.label}
			</label>
			<details
				ontoggle={(event) => {
					if (event.currentTarget.open && !pages[member.uuid]) void loadSlots(member.uuid, 0);
				}}>
				<summary aria-label={`Choose slots for ${member.meta.label}`}>Choose slots</summary>
				{#if page}
					{#each page.rows as choice (`${choice.target.node}/${choice.target.aspect ?? ''}`)}
						<label>
							<input
								type="checkbox"
								checked={selectedSlots.some((slot) => slotIs(slot, member.uuid, choice))}
								onchange={(event) =>
									toggleSlot(member.uuid, choice, event.currentTarget.checked)} />
							{choice.label}
						</label>
					{/each}
					{#if page.pending}
						<p role="status">Loading slots…</p>
					{:else if page.issue}
						<p role="alert">{page.issue}</p>
					{:else if page.rows.length === 0}
						<p>No individual slots exposed.</p>
					{/if}
					{#if page.next !== null}
						<button
							type="button"
							onclick={() => page.next !== null && void loadSlots(member.uuid, page.next)}>
							{page.issue ? 'Retry slots' : 'More slots'}
						</button>
					{/if}
				{/if}
			</details>
		{:else}
			<p>Add a group member to capture its state.</p>
		{/each}
	</div>
	<div class="actions">
		<button
			type="button"
			onclick={() => onCapture(selection)}
			disabled={selection.members.length + selection.slots.length === 0}>Capture selected</button>
		<button type="button" onclick={onClose}>Cancel</button>
	</div>
</fieldset>

<style>
	fieldset {
		margin: 0;
		min-inline-size: 0;
		border: 1px solid var(--gc-color-divider, #555);
	}
	.choices {
		display: grid;
		gap: 0.3rem;
		max-block-size: 12rem;
		overflow: auto;
	}
	label {
		display: flex;
		align-items: baseline;
		gap: 0.3rem;
		overflow-wrap: anywhere;
	}
	details {
		margin-inline-start: 1.4rem;
	}
	summary {
		cursor: pointer;
	}
	p {
		margin: 0.25rem 0;
	}
	.actions {
		display: flex;
		flex-wrap: wrap;
		gap: 0.35rem;
		margin-block-start: 0.5rem;
	}
</style>
