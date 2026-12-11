<script lang="ts">
	import IconButton from '../../../common/IconButton.svelte';
	import openEditorIcon from '../../../../style/icons/panels/open-editor.svg';
	import { appState } from '../../../../store/workbench.svelte';
	import { showPanel } from '../../../../store/ui-panels';
	import { sendSetParamIntent, sendSetTextParamSmartIntent } from '../../../../store/ui-intents';
	import type { UiNodeDto } from '../../../../types';
	import {
		authoredText,
		firstTextLine,
		isCodeWidget,
		isTextEditorWidget,
		TEXT_EDITOR_PANEL,
		textWidgetHint
	} from '../../text-editor/text-parameter';

	let {
		node,
		layoutMode = 'default',
		insideLabel = null,
		readOnly: externalReadOnly = false
	} = $props<{
		node: UiNodeDto;
		layoutMode?: 'default' | 'widget';
		insideLabel?: string | null;
		readOnly?: boolean;
	}>();

	let session = $derived(appState.session);
	let liveNode = $derived(session?.graph.state.nodesById.get(node.node_id) ?? node);
	let param = $derived(liveNode.data.kind === 'parameter' ? liveNode.data.param : null);
	let readOnly = $derived(Boolean(param?.read_only) || externalReadOnly);
	let enabled = $derived(liveNode.meta.enabled);
	let value = $derived(authoredText(param));
	let firstLine = $derived(firstTextLine(value));

	let draftValue = $state('');
	let inlineLabel = $derived(typeof insideLabel === 'string' ? insideLabel.trim() : '');
	let widgetHint = $derived(textWidgetHint(param));
	let code = $derived(isCodeWidget(widgetHint));
	let multiline = $derived(isTextEditorWidget(widgetHint));
	let showsInlineLabel = $derived(layoutMode === 'widget' && inlineLabel.length > 0);

	$effect(() => {
		draftValue = value;
	});

	function openTextEditor() {
		showPanel({
			panelType: TEXT_EDITOR_PANEL,
			params: { parameterUuid: liveNode.uuid },
			position: { referencePanelId: 'inspector', direction: 'left' }
		});
	}

	const commitValue = async (nextValue: string): Promise<void> => {
		if (!param || param.value.kind !== 'str' || readOnly || !enabled) {
			return;
		}
		if (nextValue === value) {
			return;
		}

		draftValue = nextValue;
		if (code) {
			await sendSetParamIntent(
				liveNode.node_id,
				{ kind: 'str', value: nextValue },
				param.event_behaviour
			);
		} else {
			await sendSetTextParamSmartIntent(liveNode.node_id, nextValue, param.event_behaviour);
		}
	};

	const updateDraftValue = (event: Event): void => {
		draftValue = (event.target as HTMLInputElement | HTMLTextAreaElement).value;
	};

	const commitTargetValue = (target: HTMLInputElement | HTMLTextAreaElement): void => {
		void commitValue(target.value);
	};

	const resetTargetValue = (target: HTMLInputElement | HTMLTextAreaElement): void => {
		draftValue = value;
		target.blur();
	};
</script>

{#if multiline && layoutMode === 'default'}
	<div class="text-parameter-preview">
		<span class="first-line" class:code title={firstLine || undefined}>{firstLine || '—'}</span>
		<IconButton
			icon={openEditorIcon}
			class="open-text-editor"
			label={`Open ${liveNode.meta.label} in Text Editor`}
			onclick={openTextEditor} />
	</div>
{:else if showsInlineLabel}
	<div class="string-editor-shell widget-layout" class:multiline-layout={multiline}>
		<span class="string-editor-prefix">{inlineLabel} :</span>
		{#if multiline}
			<textarea
				class="string-editor inline-labeled multiline"
				class:code
				value={draftValue}
				disabled={!enabled}
				readonly={readOnly}
				rows="5"
				class:readonly={readOnly}
				oninput={updateDraftValue}
				onblur={(event) => {
					commitTargetValue(event.target as HTMLTextAreaElement);
				}}
				onkeydown={(event) => {
					const target = event.target as HTMLTextAreaElement;
					if ((event.key === 'Enter' && (event.ctrlKey || event.metaKey)) || event.key === 'Tab') {
						commitTargetValue(target);
					}
					if (event.key === 'Escape') {
						resetTargetValue(target);
					}
				}}></textarea>
		{:else}
			<input
				type="text"
				class="string-editor inline-labeled"
				value={draftValue}
				disabled={!enabled}
				readonly={readOnly}
				class:readonly={readOnly}
				onchange={(event) => {
					commitTargetValue(event.target as HTMLInputElement);
				}}
				onkeydown={(event) => {
					if (event.key === 'Enter') {
						const target = event.target as HTMLInputElement;
						commitTargetValue(target);
						target.blur();
					}
					if (event.key === 'Escape') {
						resetTargetValue(event.target as HTMLInputElement);
					}
				}} />
		{/if}
	</div>
{:else if multiline}
	<textarea
		class="string-editor multiline"
		class:code
		class:widget-layout={layoutMode === 'widget'}
		value={draftValue}
		disabled={!enabled}
		readonly={readOnly}
		rows="5"
		class:readonly={readOnly}
		oninput={updateDraftValue}
		onblur={(event) => {
			commitTargetValue(event.target as HTMLTextAreaElement);
		}}
		onkeydown={(event) => {
			const target = event.target as HTMLTextAreaElement;
			if ((event.key === 'Enter' && (event.ctrlKey || event.metaKey)) || event.key === 'Tab') {
				commitTargetValue(target);
			}
			if (event.key === 'Escape') {
				resetTargetValue(target);
			}
		}}></textarea>
{:else}
	<input
		type="text"
		class="string-editor"
		class:widget-layout={layoutMode === 'widget'}
		value={draftValue}
		disabled={!enabled}
		readonly={readOnly}
		class:readonly={readOnly}
		onchange={(event) => {
			commitTargetValue(event.target as HTMLInputElement);
		}}
		onkeydown={(event) => {
			if (event.key === 'Enter') {
				const target = event.target as HTMLInputElement;
				commitTargetValue(target);
				target.blur();
			}
			if (event.key === 'Escape') {
				resetTargetValue(event.target as HTMLInputElement);
			}
		}} />
{/if}

<style>
	.text-parameter-preview {
		display: flex;
		align-items: center;
		gap: 0.1rem;
		inline-size: 100%;
		min-inline-size: 0;
	}

	.first-line {
		flex: 1;
		min-inline-size: 0;
		overflow: hidden;
		padding-inline: 0.35rem;
		white-space: pre;
		text-overflow: ellipsis;
		font-size: 0.72rem;
		color: color-mix(in srgb, var(--gc-color-text) 80%, transparent);
	}

	.first-line.code {
		font-family: ui-monospace, monospace;
	}

	.text-parameter-preview :global(.open-text-editor) {
		inline-size: 1.3rem;
		block-size: 1.3rem;
		pointer-events: auto;
	}

	.string-editor-shell {
		display: flex;
		align-items: center;
		gap: 0.55rem;
		inline-size: 100%;
		block-size: 100%;
		min-inline-size: 0;
		padding: 0.6rem 0.8rem;
		border-radius: 0.75rem;
		background: rgb(from var(--gc-color-background) r g b / 0.48);
		border: solid 0.06rem rgb(from var(--gc-color-panel-outline) r g b / 0.48);
		box-sizing: border-box;
	}

	.string-editor-shell.multiline-layout {
		align-items: flex-start;
	}

	.string-editor-prefix {
		flex: 0 0 auto;
		font-size: 0.72rem;
		font-weight: 600;
		white-space: nowrap;
	}

	.string-editor {
		flex: 1;
		height: 100%;
		box-sizing: border-box;
		font-size: 0.75rem;
	}

	.string-editor.widget-layout {
		inline-size: 100%;
		block-size: 100%;
	}

	.string-editor.inline-labeled {
		border: none;
		background: transparent;
		padding: 0;
		min-inline-size: 0;
		outline: none;
	}

	.string-editor.multiline {
		min-block-size: 6rem;
		resize: vertical;
		padding: 0.55rem 0.7rem;
		line-height: 1.45;
		font: inherit;
	}

	.string-editor.code {
		font-family: ui-monospace, monospace;
		tab-size: 4;
	}
</style>
