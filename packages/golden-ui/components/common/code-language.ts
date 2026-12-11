import { css } from '@codemirror/lang-css';
import { html } from '@codemirror/lang-html';
import { javascript } from '@codemirror/lang-javascript';
import { json } from '@codemirror/lang-json';
import { StreamLanguage, type StreamParser } from '@codemirror/language';
import { shader } from '@codemirror/legacy-modes/mode/clike';
import type { Extension } from '@codemirror/state';

// The legacy package types use the original streamparser's nominal StringStream type.
// The parser uses only the compatible public stream methods.
const glsl = StreamLanguage.define(shader as unknown as StreamParser<unknown>);

export const languageLabels = {
	plain: 'Plain text',
	glsl: 'GLSL',
	javascript: 'JavaScript',
	json: 'JSON',
	html: 'HTML',
	css: 'CSS'
};

export type CodeLanguage = keyof typeof languageLabels;

export function codeLanguageExtension(language: CodeLanguage): Extension {
	switch (language) {
		case 'glsl':
			return glsl;
		case 'javascript':
			return javascript();
		case 'json':
			return json();
		case 'html':
			return html();
		case 'css':
			return css();
		default:
			return [];
	}
}

export function detectCodeLanguage(value: string, hint = ''): CodeLanguage {
	const source = value.slice(0, 8192).trimStart();
	// ShaderToy exports are JSON, while GLSL, ISF and raw ShaderToy source use GLSL.
	const looksLikeJson = /^(?:\{\s*(?:"|\})|\[\s*(?:\{|\[|"|\]|-?\d|true\b|false\b|null\b))/.test(
		source
	);
	if (hint === 'shader') return /^[{\[]/.test(source) ? 'json' : 'glsl';
	if (Object.hasOwn(languageLabels, hint)) return hint as CodeLanguage;
	if (looksLikeJson) return 'json';
	if (/^(?:<!doctype\s+html\b|<!--|<\/?[a-z][\w-]*(?:\s|\/?>))/i.test(source)) return 'html';
	if (
		/^\s*#\s*version\b|\bvoid\s+main(?:Image)?\s*\(|\buniform\s+(?:[biu]?vec[234]|float|int|sampler\w+)\b/m.test(
			source
		)
	)
		return 'glsl';
	if (/^\s*(?:const|let|var|function|import|export|class)\s+[$\w{*]|\b=>\s*\{/m.test(source))
		return 'javascript';
	if (/^[\w.*#:@\[][^{};\n]*\{\s*(?:--)?[\w-]+\s*:/m.test(source)) return 'css';
	return 'plain';
}
