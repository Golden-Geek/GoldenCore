import type { UiParamDto } from '../../../types';

export const TEXT_EDITOR_PANEL = 'textEditor';

export function textWidgetHint(parameter: UiParamDto | null): string {
	return (parameter?.ui_hints?.widget ?? '').trim().toLowerCase();
}

export function isCodeWidget(hint: string): boolean {
	return hint === 'code' || hint.startsWith('code:');
}

export function isTextEditorWidget(hint: string): boolean {
	return isCodeWidget(hint) || hint === 'textarea' || hint === 'multiline';
}

export function authoredText(parameter: UiParamDto | null): string {
	if (!parameter || parameter.value.kind !== 'str') return '';
	const { mode, spec } = parameter.control;
	return mode === 'templateText' && spec.mode === 'templateText'
		? spec.template
		: parameter.value.value;
}

export function firstTextLine(value: string): string {
	return value.split(/\r\n?|\n/, 1)[0] ?? '';
}
