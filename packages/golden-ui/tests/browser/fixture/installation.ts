import { mount } from 'svelte';
import { mockIPC } from '@tauri-apps/api/mocks';
import Dialog from '../../../components/app/ExtensionManagerDialog.svelte';
import type { InstallPlanItem } from '../../../generated/extension_contracts/InstallPlanItem';
import type { ExtensionManagerRequest } from '../../../generated/extension_contracts/ExtensionManagerRequest';
import type { InstallProgress } from '../../../generated/extension_contracts/InstallProgress';
import type { Channel } from '@tauri-apps/api/core';

const calls: ExtensionManagerRequest[] = [];
const status = {
	epoch: '5',
	installed: {},
	repositories: {},
	desiredEnabled: {},
	confirmedEnabled: {},
	active: {},
	candidate: null,
	retiring: [],
	diagnostics: [],
	activeButUnsaved: false
};
const plan = { epoch: status.epoch, id: '90f4111b-859c-4846-93fa-36107b6f43de' };
const official = {
	kind: 'official' as const,
	publisher: 'Example Studio',
	repository: 'https://code.example.test/base',
	index: 'a'.repeat(64)
};
const item = (name: string, requiredBy: Record<string, string>): InstallPlanItem => ({
	name,
	optional: [],
	selection: { package: 'lab.' + name, digest: name[0].repeat(64) },
	version: '1.2.0',
	previousVersion: null,
	archiveBytes: 2400,
	action: 'install',
	direct: name === 'add',
	provenance: official,
	permissions: [],
	approved: [],
	manuallyDisabled: false,
	requiredBy
});
const base = item('base', { 'lab.core': '^1', 'lab.add': '>=1' });
base.manuallyDisabled = true;
base.action = 'enable';
base.permissions = [
	{ kind: 'file', scope: 'preview', required: true },
	{ kind: 'network', scope: 'public', required: false }
];
const middle = item('core', { 'lab.add': '^1' });
middle.provenance = { kind: 'git', url: 'https://code.example.test/core' };
middle.permissions = [{ kind: 'file', scope: 'preview', required: true }];
const leaf = item('add', {});
leaf.optional = [{ id: 'lab.extra', range: '^1', optional: true, source: { kind: 'official' } }];
leaf.permissions = [
	{ kind: 'service', scope: 'assets', required: true },
	{ kind: 'nativeHelper', scope: 'windows-x64', required: true },
	{ kind: 'nativeHelper', scope: 'linux-x64', required: true }
];
leaf.approved = [{ kind: 'service', scope: 'assets' }];
const helper = {
	selection: leaf.selection,
	target: {
		os: 'windows',
		arch: 'x86_64',
		variant: 'windows-x64',
		executable: { path: 'native/helper.exe', bytes: 1234, sha256: 'f'.repeat(64) },
		dependencies: [],
		privileges: leaf.permissions.map(({ kind, scope }) => ({ kind, scope }))
	}
};
let stop: (() => void) | undefined;
const installed = [leaf, middle, base];
const managed = location.search === '?managed';
if (managed) {
	status.installed = Object.fromEntries(
		installed.map(({ selection }) => [selection.package, [selection.digest]])
	);
	status.desiredEnabled = Object.fromEntries(
		installed.map(({ selection }) => [selection.package, selection.digest])
	);
	Object.assign(status, {
		locked: Object.fromEntries(
			installed.map((item) => [
				item.selection.package,
				{
					digest: item.selection.digest,
					version: item.version,
					provenance: item.provenance,
					root: item.direct ? '*' : null,
					pinned: false,
					dependencies: []
				}
			])
		)
	});
}
let revision = 0;

Object.assign(window, { calls });
mockIPC(async (command, args) => {
	const { request, progress } = args as {
		request: ExtensionManagerRequest;
		progress: Channel<InstallProgress>;
	};
	if (command !== 'manage_extensions') throw new Error('Unexpected request');
	calls.push(request);
	switch (request.kind) {
		case 'status':
			return { kind: 'status', status, development: null };
		case 'catalog':
			return {
				kind: 'catalog',
				listings: installed.map((item) => ({
					name: item.name,
					selection: item.selection,
					version: item.version
				}))
			};
		case 'checkRepositoryUpdates':
			return {
				kind: 'repositoryUpdates',
				updates: [{ package: 'lab.add', version: '2.0.0' }],
				diagnostics: []
			};
		case 'review':
			return { kind: 'review', review: null, screenshots: [] };
		case 'planRemove': {
			const index = installed.findIndex((item) => item.selection.package === request.package);
			const entries = installed
				.slice(0, request.disableOnly ? index + 1 : undefined)
				.map((item, i) => ({
					package: item.selection.package,
					version: item.version,
					direct: item.direct,
					orphan: i > index,
					enabled: true,
					requiredBy: Object.keys(item.requiredBy),
					pinned: false,
					project: false
				}));
			return {
				kind: 'plan',
				review: {
					plan: { ...plan, id: 'removal-' + ++revision },
					target: request.package,
					expiresAtMs: String(Date.now() + 900000),
					items: [],
					helpers: [],
					diagnostics: [],
					phase: 'awaitingReview',
					removal: { ...request, entries }
				}
			};
		}
		case 'officialCatalog':
			return {
				kind: 'officialCatalog',
				configured: true,
				fresh: true,
				releases: ['1.2.0', '1.1.0'].map((version) => ({
					package: 'lab.add',
					name: 'Example add-on',
					version,
					description: 'Fixture',
					tags: ['fixture'],
					publisher: official.publisher,
					prerelease: false
				}))
			};
		case 'planInstall':
			progress.onmessage({ plan, phase: 'fetching', requests: 2, bytes: '2048' });
			if (request.target.kind === 'git')
				return new Promise((resolve) => (stop = () => resolve({ kind: 'cancelled' })));
			leaf.provenance = request.target.kind === 'localFile' ? { kind: 'localFile' } : official;
			leaf.version =
				request.target.kind === 'official' ? (request.target.version ?? '1.2.0') : '1.2.0';
			return {
				kind: 'plan',
				review: {
					plan,
					phase: 'awaitingReview',
					expiresAtMs: String(Date.now() + 900000),
					target: leaf.selection.package,
					items: [base, middle, leaf],
					helpers: [helper],
					diagnostics: []
				}
			};
		case 'reviseInstall': {
			const revision = request.revision;
			if (revision.kind === 'optional' && revision.selected) {
				return {
					kind: 'sourceNeeded',
					plan: { ...plan, id: 'missing' },
					package: 'lab.extra',
					hasOptions: true,
					issue: { message: 'No source for lab.extra' }
				};
			}
			const extra = item('extra', { 'lab.add': '^1' });
			if (revision.kind === 'source') extra.provenance = { kind: 'git', url: revision.url };
			return {
				kind: 'plan',
				review: {
					plan: { ...plan, id: 'amended' },
					phase: 'awaitingReview',
					expiresAtMs: String(Date.now() + 900000),
					target: leaf.selection.package,
					items: revision.kind === 'source' ? [extra, base, middle, leaf] : [base, middle, leaf],
					helpers: [helper],
					diagnostics: []
				}
			};
		}
		case 'cancelPlan':
			stop?.();
			stop = undefined;
			return { kind: 'cancelled' };
		case 'commitPlan':
			return { kind: 'status', status: { ...status, epoch: '6' }, development: null };
		default:
			throw new Error('Unexpected manager command ' + request.kind);
	}
});
mount(Dialog, { target: document.querySelector('main')!, props: { close: () => {} } });
