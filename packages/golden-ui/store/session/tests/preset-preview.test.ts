import { describe, expect, it } from 'vitest';
import type { UiPresetPreviewRequest } from '../../../generated/rust_protocol/UiPresetPreviewRequest';
import type { UiPresetPreviewResponse } from '../../../generated/rust_protocol/UiPresetPreviewResponse';
import type { UiPresetPreviewRow } from '../../../generated/rust_protocol/UiPresetPreviewRow';
import { createPresetPreviewStore } from '../preset-preview.svelte';

function fixture() {
	const scope = {
		projectGeneration: 1,
		snapshotGeneration: 1,
		historyRevision: 0,
		available: true
	};
	const live = new Set(['scene', 'variation', 'level', 'lights']);
	const pending: {
		request: UiPresetPreviewRequest;
		signal: AbortSignal;
		resolve: (response: UiPresetPreviewResponse) => void;
	}[] = [];
	const preview = createPresetPreviewStore({
		scope: () => ({ ...scope }),
		isLive: (uuid) => live.has(uuid),
		read: (request, signal) => new Promise((resolve) => pending.push({ request, signal, resolve }))
	});

	return { preview, scope, live, pending };
}

function row(preset: string): UiPresetPreviewRow {
	const target = { node: 'level', aspect: null };
	return {
		preset,
		target,
		state: 'local',
		value: { Float: 0.75 },
		summary: 'Lights destination',
		origin: { preset: 'scene', member: 'member', memberLabel: 'Lights', slot: target },
		originLabel: 'Scene',
		providerLabel: 'Lights'
	};
}

describe('read-only preset hover', () => {
	it('previews the Enabled aspect in both directions', async () => {
		const { preview, pending } = fixture();
		const target = { node: 'level', aspect: 'node-enabled' };
		const enabled = { ...row('scene'), target, value: { Bool: false } };
		preview.register('target', target.node);
		preview.register('preset', 'scene');
		const hover = Symbol();
		preview.setHover(hover, 'target', target.node, target.aspect);
		await Promise.resolve();
		expect(pending[0].request.query).toEqual({
			kind: 'presets', source: target.node, presets: ['scene'], aspect: target.aspect
		});
		pending[0].resolve({ rows: [enabled] });
		await Promise.resolve();
		expect(preview.preset('scene')).toEqual(enabled);

		preview.setHover(hover, 'preset', 'scene');
		await Promise.resolve();
		pending[1].resolve({ rows: [row('scene'), enabled] });
		await Promise.resolve();
		expect(preview.target(target.node, target.aspect)?.value).toEqual({ Bool: false });
		expect(preview.target(target.node)?.value).toEqual({ Float: 0.75 });
	});

	it('shows only the current preset and clears on gesture, removal and pointer exit', async () => {
		const { preview, pending, live, scope } = fixture();
		preview.register('target', 'level');
		const hover = Symbol();
		expect(preview.enabled).toBe(true);
		preview.setEnabled(false);
		preview.setHover(hover, 'preset', 'scene');
		await Promise.resolve();
		expect(pending).toHaveLength(0);

		preview.setEnabled(true);
		await Promise.resolve();
		expect(pending[0].request.query).toEqual({
			kind: 'targets',
			preset: 'scene',
			nodes: ['level']
		});
		preview.setHover(hover, 'preset', 'variation');
		await Promise.resolve();
		expect(pending[0].signal.aborted).toBe(true);
		pending[1].resolve({ rows: [row('variation')] });
		pending[0].resolve({ rows: [row('scene')] });
		await Promise.resolve();
		expect(preview.target('level')).toEqual(row('variation'));

		scope.available = false;
		expect(preview.target('level')).toBeUndefined();
		preview.refresh();
		scope.available = true;
		await Promise.resolve();
		pending[2].resolve({ rows: [row('variation')] });
		await Promise.resolve();
		expect(preview.target('level')).toEqual(row('variation'));

		live.delete('level');
		expect(preview.target('level')).toBeUndefined();
		preview.clearHover(hover);
		live.add('level');
		expect(preview.target('level')).toBeUndefined();
	});

	it('retains the visible preview while target registration refreshes the request', async () => {
		const { preview, pending, live } = fixture();
		preview.register('target', 'level');
		preview.setHover(Symbol(), 'preset', 'scene');
		await Promise.resolve();
		pending[0].resolve({ rows: [row('scene')] });
		await Promise.resolve();
		const shown = preview.target('level');
		live.add('other');
		preview.register('target', 'other');
		expect(preview.target('level')).toBe(shown);
		await Promise.resolve();
		expect(preview.target('level')).toBe(shown);
		pending[1].resolve({ rows: [row('scene')] });
		await Promise.resolve();
		expect(preview.target('level')).toEqual(row('scene'));
	});

	it('previews indirect sources for visible rows and rejects delayed replies across replacement', async () => {
		const { preview, pending, scope } = fixture();
		const unmount = preview.register('preset', 'variation');
		const hover = Symbol();
		preview.setHover(hover, 'target', 'lights');
		await Promise.resolve();
		expect(pending[0].request).toEqual({
			projectGeneration: 1,
			query: { kind: 'presets', source: 'lights', presets: ['variation'] }
		});
		pending[0].resolve({ rows: [row('scene'), row('variation')] });
		await Promise.resolve();
		expect(preview.preset('scene')).toBeUndefined();
		expect(preview.preset('variation')).toEqual(row('variation'));

		scope.historyRevision++;
		expect(preview.preset('variation')).toEqual(row('variation'));
		preview.refresh();
		await Promise.resolve();
		scope.projectGeneration++;
		scope.snapshotGeneration++;
		preview.resetHover();
		pending[1].resolve({ rows: [row('variation')] });
		await Promise.resolve();
		expect(preview.preset('variation')).toBeUndefined();
		expect(pending[1].signal.aborted).toBe(true);

		preview.setHover(hover, 'target', 'lights');
		await Promise.resolve();
		expect(pending[2].request.projectGeneration).toBe(2);
		unmount();
		pending[2].resolve({ rows: [row('variation')] });
		await Promise.resolve();
		expect(preview.preset('variation')).toBeUndefined();
	});
});
