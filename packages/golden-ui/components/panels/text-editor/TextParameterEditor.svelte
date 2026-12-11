<script lang="ts">
	import { untrack } from 'svelte';
	import type { SvelteMap } from 'svelte/reactivity';
	import { appState, type WorkbenchSession } from '../../../store/workbench.svelte';
	import { parameterValueReadOnly } from '../../../store/parameter-value-access';
	import { sendSetParamIntent, sendSetTextParamSmartIntent } from '../../../store/ui-intents';
	import type { UiNodeDto } from '../../../types';
	import CodeEditor from '../../common/CodeEditor.svelte';
	import { detectCodeLanguage, languageLabels } from '../../common/code-language';
	import { authoredText, isCodeWidget, textWidgetHint } from './text-parameter';

	let {
		node,
		session,
		drafts
	}: { node: UiNodeDto; session: WorkbenchSession; drafts: SvelteMap<string, string> } = $props();
	const generation = untrack(() => session.snapshotGeneration);
	const parameter = $derived(node.data.kind === 'parameter' ? node.data.param : null);
	const text = $derived(authoredText(parameter));
	const hint = $derived(textWidgetHint(parameter));
	const draft = $derived(drafts.get(node.uuid) ?? text);
	const language = $derived(detectCodeLanguage(draft, hint.split(':')[1]));
	const readonly = $derived(
		parameterValueReadOnly(parameter) ||
			!node.meta.enabled ||
			session.status !== 'connected' ||
			session.loading.visible
	);
	let applying = $state(false);
	let error = $state('');

	$effect(() => {
		if (draft === text) drafts.delete(node.uuid);
	});

	async function commit(value: string): Promise<void> {
		if (
			!parameter ||
			readonly ||
			applying ||
			value === text ||
			appState.session !== session ||
			session.snapshotGeneration !== generation ||
			session.getNodeData(node.node_id)?.uuid !== node.uuid
		)
			return;
		applying = true;
		error = '';
		try {
			const applied = isCodeWidget(hint)
				? await sendSetParamIntent(node.node_id, { kind: 'str', value }, parameter.event_behaviour)
				: await sendSetTextParamSmartIntent(node.node_id, value, parameter.event_behaviour);
			// A normal acknowledgement is projected back through the same parameter as the Inspector.
			if (!applied) error = 'The text edit could not be applied.';
		} catch {
			error = 'The text edit could not be applied.';
		} finally {
			applying = false;
		}
	}
</script>

<div class="toolbar">
	<h2 title={node.meta.label}>{node.meta.label}</h2>
	<span class="language" title="Editor syntax">{languageLabels[language]}</span>
	{#if readonly}
		<span class="status">Read only</span>
	{:else}
		<button
			type="button"
			title="Apply text (Ctrl/Cmd+Enter)"
			disabled={applying || draft === text}
			onclick={() => void commit(draft)}>Apply</button>
	{/if}
</div>
<div class="editor-body">
	<CodeEditor
		value={draft}
		label={node.meta.label}
		{readonly}
		{language}
		fill
		commitOnEnter
		onchange={(value) => {
			error = '';
			drafts.set(node.uuid, value);
		}}
		oncommit={commit} />
</div>
{#if error}<p class="error" role="status">{error}</p>{/if}

<style>
	.toolbar {
		display: flex;
		align-items: center;
		gap: 0.55rem;
		flex: none;
		padding: 0.3rem 0.55rem;
		font-size: 0.72rem;
	}

	h2 {
		flex: 1;
		min-width: 0;
		margin: 0;
		overflow: hidden;
		font: inherit;
		font-weight: 650;
		text-overflow: ellipsis;
		white-space: nowrap;
	}

	.language,
	.status {
		color: color-mix(in srgb, var(--gc-color-text) 70%, transparent);
		white-space: nowrap;
	}

	button {
		padding: 0.2rem 0.55rem;
		border-radius: 0.3rem;
		font: inherit;
	}

	.editor-body {
		flex: 1;
		min-inline-size: 0;
		min-block-size: 0;
		overflow: hidden;
	}

	.error {
		margin: 0;
		padding: 0.25rem 0.55rem;
		font-size: 0.72rem;
	}
</style>
