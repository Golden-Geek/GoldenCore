import { EditorState } from '@codemirror/state';
import { ensureSyntaxTree } from '@codemirror/language';
import { describe, expect, it } from 'vitest';
import { codeLanguageExtension, detectCodeLanguage } from '../code-language';
import { firstTextLine } from '../../panels/text-editor/text-parameter';

describe('Text Editor syntax', () => {
	it.each([
		['/*{"INPUTS":[]}*/\nvoid main() { gl_FragColor = vec4(1.0); }', '', 'glsl'],
		['void mainImage(out vec4 c, in vec2 p) {}', 'shader', 'glsl'],
		['uniform float amount;', 'shader', 'glsl'],
		['{"Shader":{"renderpass":[]}}', 'shader', 'json'],
		['[{ "enabled": true }]', '', 'json'],
		['<article><p>Hello</p></article>', '', 'html'],
		['.header { color: red; }', '', 'css'],
		['const amount = 0.5;', '', 'javascript'],
		['An ordinary first line.\nAnd some more text.', '', 'plain'],
		['Some deeply ambiguous text', 'css', 'css']
	])('detects %j with hint %j as %s', (value, hint, expected) => {
		expect(detectCodeLanguage(value, hint)).toBe(expected);
	});

	it('parses GLSL comments, types, keywords, built-ins and literals', () => {
		const doc = '// comment\nuniform vec4 tint;\nvoid main() { gl_FragColor = vec4(1.0); }';
		const state = EditorState.create({ doc, extensions: codeLanguageExtension('glsl') });
		const tree = ensureSyntaxTree(state, doc.length, 1000)?.toString() ?? '';
		for (const token of ['comment', 'keyword', 'type', 'number']) expect(tree).toContain(token);
	});

	it('uses the literal first line, including an empty line or leading spaces', () => {
		expect(firstTextLine('  // Hi\r\nnext')).toBe('  // Hi');
		expect(firstTextLine('first\rsecond')).toBe('first');
		expect(firstTextLine('\nnext')).toBe('');
	});
});
