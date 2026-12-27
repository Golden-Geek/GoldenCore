<script lang="ts">
	import { Channel, invoke } from '@tauri-apps/api/core';
	import { onMount, tick } from 'svelte';
	import { flip } from 'svelte/animate';
	import { fade, slide } from 'svelte/transition';
	import { prefersReducedMotion } from 'svelte/motion';
	import { appState } from '../../store/workbench.svelte';
	import type { ExtensionManagerReply } from '../../generated/extension_contracts/ExtensionManagerReply';
	import type { ExtensionManagerRequest } from '../../generated/extension_contracts/ExtensionManagerRequest';
	import type { ExtensionActivationReview } from '../../generated/extension_contracts/ExtensionActivationReview';
	import type { ExtensionDevelopmentStatus } from '../../generated/extension_contracts/ExtensionDevelopmentStatus';
	import type { ExtensionStatus } from '../../generated/extension_contracts/ExtensionStatus';
	import type { ExtensionListing } from '../../generated/extension_contracts/ExtensionListing';
	import type { ExtensionScreenshot } from '../../generated/extension_contracts/ExtensionScreenshot';
	import type { ExtensionRegistryReport } from '../../generated/extension_contracts/ExtensionRegistryReport';
	import type { ExtensionRepositoryUpdate } from '../../generated/extension_contracts/ExtensionRepositoryUpdate';
	import type { ExtensionRepositoryRelease } from '../../generated/extension_contracts/ExtensionRepositoryRelease';
	import type { ExtensionProjectChoice } from '../../generated/extension_contracts/ExtensionProjectChoice';
	import type { PackageSelection } from '../../generated/extension_contracts/PackageSelection';
	import type { PermissionScope } from '../../generated/extension_contracts/PermissionScope';
	import type { Diagnostic } from '../../generated/extension_contracts/Diagnostic';
	import ExtensionRegistry from './ExtensionRegistry.svelte';
	import ExtensionInstallReview from './ExtensionInstallReview.svelte';
	import ExtensionRemovalReview from './ExtensionRemovalReview.svelte';
	import OfficialExtensions from './OfficialExtensions.svelte';
	import type { InstallTarget } from '../../generated/extension_contracts/InstallTarget';
	import type { InstallPlanReview } from '../../generated/extension_contracts/InstallPlanReview';
	import type { InstallProgress } from '../../generated/extension_contracts/InstallProgress';
	import { formatSize, type Commit } from './installation-review';
	import ExtensionDevelopment from './ExtensionDevelopment.svelte';
	import ExtensionPackageDetails from './ExtensionPackageDetails.svelte';
	import ExtensionPackageCard from './ExtensionPackageCard.svelte';
	import {
		extensionSearchIndex,
		extensionSearchScore,
		extensionSearchTerms
	} from './extension-search';
	import extensionIcon from '../../style/icons/extension.svg?raw';
	import installIcon from '../../style/icons/add.svg?raw';

	const views = [
		{ id: 'installed', label: 'Installed' },
		{ id: 'available', label: 'Available' },
		{ id: 'registry', label: 'Registry' },
		{ id: 'development', label: 'Development' }
	] as const;
	type View = (typeof views)[number]['id'];

	const { close, installLink, consumeInstallLink, updates, onUpdates }: {
		close: () => void;
		installLink?: Extract<InstallTarget, { kind: 'git' | 'official' }> | null;
		consumeInstallLink?: () => void;
		updates?: ExtensionRepositoryUpdate[];
		onUpdates?: (updates: ExtensionRepositoryUpdate[], diagnostics: Diagnostic[]) => void;
	} = $props();
	let dialog: HTMLDialogElement;
	let search = $state<HTMLInputElement>();
	let cancelConfirmation = $state<HTMLButtonElement>();
	let status = $state<ExtensionStatus | null>(null);
	let development = $state<ExtensionDevelopmentStatus | null>(null);
	let registry = $state<ExtensionRegistryReport | null>(null);
	let view = $state<View>('installed');
	let query = $state('');
	let showRepositoryForm = $state(false);
	let repositoryUrl = $state('');
	let repositoryVersion = $state('');
	let repositoryReleases = $state<ExtensionRepositoryRelease[]>([]);
	let releasesLoading = $state(false);
	let releaseError = $state('');
	let releaseRequest = 0;
	let repositoryInput = $state<HTMLInputElement>();
	let repositoryUpdates = $state<ExtensionRepositoryUpdate[]>([]);
	let repositoryIssues = $state<Diagnostic[]>([]);
	let repositoryCheck = $state(false);
	let repositoryMessage = $state('');
	let listings = $state<ExtensionListing[]>([]);
	let selection = $state<PackageSelection | null>(null);
	let review = $state<ExtensionActivationReview | null>(null);
	let screenshots = $state<ExtensionScreenshot[]>([]);
	let confirmation = $state<{
		request: ExtensionManagerRequest;
		label: string;
		question: string;
	} | null>(null);
	let failure = $state<Diagnostic | string | null>(null);
	let message = $state('');
	let busy = $state(false);
	let official = $state<Extract<ExtensionManagerReply, { kind: 'officialCatalog' }> | null>(null);
	let plan = $state<InstallPlanReview | null>(null);
	let sourceNeeded = $state<Extract<ExtensionManagerReply, { kind: 'sourceNeeded' }> | null>(null);
	let sourceUrl = $state('');
	const reviewing = $derived(!!plan || !!sourceNeeded);
	let progress = $state<InstallProgress | null>(null);
	let installing = $state(false);
	let cancelling = $state(false);
	let cancelResult: Promise<boolean> | null = null;
	let offline = $state(false);
	let body: HTMLDivElement;
	const phaseLabels = {
		resolving: 'Resolving dependencies',
		fetching: 'Downloading releases',
		verifying: 'Verifying archives',
		awaitingReview: 'Opening review',
		preparing: 'Preparing extensions',
		activating: 'Activating extensions',
		confirming: 'Saving installation',
		failed: 'Installation failed',
		cancelled: 'Cancelled'
	};
	let catalogFailure = $state<Diagnostic | string | null>(null);
	let catalogKey = '{}';
	let confirmationTrigger: HTMLElement | null = null;
	let refreshPending = false;
	let operationVersion = 0;
	let registryHistory: number | null = null;

	$effect(() => {
		if (!installLink || busy || reviewing) return;
		const target = installLink;
		consumeInstallLink?.();
		if (target.kind === 'git') openRepository(target.url, target.version);
		else install(target);
	});

	const invokeManager = (request: ExtensionManagerRequest) =>
		invoke<ExtensionManagerReply>('manage_extensions', { request });
	const scopeKey = ({ kind, scope }: PermissionScope) => kind + ':' + scope;
	const permissionLabel = ({ kind, scope }: PermissionScope) =>
		kind === 'aiGeneration'
			? 'Send prompts to your AI provider · ' + scope
			: kind.replace(/[A-Z]/g, (letter) => ' ' + letter.toLowerCase()) + ' · ' + scope;

	const duration = $derived(prefersReducedMotion.current ? 0 : 185);
	const hasRepositories = $derived(
		Object.keys(status?.repositories ?? {}).length > 0 ||
			Object.values(status?.locked ?? {}).some((record) => record.provenance.kind === 'official')
	);
	const packages = $derived.by(() => {
		const byPackage = new Map<string, ExtensionListing[]>();
		for (const listing of listings) {
			const { package: id, digest } = listing.selection;
			if (!status?.installed[id]?.includes(digest)) continue;
			const releases = byPackage.get(id) ?? [];
			releases.push(listing);
			byPackage.set(id, releases);
		}
		return Object.entries(status?.installed ?? {}).map(([id, digests]) => {
			const releases = byPackage.get(id) ?? [];
			const locked = status?.locked?.[id];
			const currentDigest = status?.desiredEnabled[id] ?? locked?.digest;
			const current = releases.find(({ selection }) => selection.digest === currentDigest);
			const preferred = current ?? releases[0];
			// The host returns releases in SemVer precedence order, ignoring build metadata.
			const latest = releases[0];
			const update =
				current && latest && current.version.split('+')[0] !== latest.version.split('+')[0]
					? latest
					: undefined;
			return {
				id,
				locked,
				missing: !preferred || (!!currentDigest && !current),
				preferred,
				defaultDigest:
					currentDigest && digests.includes(currentDigest)
						? currentDigest
						: (preferred?.selection.digest ?? digests[0]),
				options: [
					...releases.map(({ selection, version }) => ({ digest: selection.digest, version })),
					...digests
						.filter((digest) => !releases.some((release) => release.selection.digest === digest))
						.map((digest) => ({ digest, version: null }))
				],
				update,
				repository: status?.repositories?.[id] || locked?.provenance.kind === 'official',
				repositoryUpdate: (repositoryCheck ? updates ?? repositoryUpdates : repositoryUpdates)
					.find((release) => release.package === id),
				words: extensionSearchIndex(id, releases),
				state: status?.active[id]
					? status.active[id].origin.kind === 'development'
						? ('Development' as const)
						: ('Active' as const)
					: status?.desiredEnabled[id]
						? ('Unavailable' as const)
						: ('Disabled' as const)
			};
		});
	});
	const matches = $derived.by(() => {
		const terms = extensionSearchTerms(query);
		return packages
			.map((card) => ({ card, score: extensionSearchScore(card.words, terms) }))
			.filter(({ score }) => score >= 0)
			.sort(
				(left, right) =>
					right.score - left.score ||
					(left.card.preferred?.name ?? left.card.id).localeCompare(
						right.card.preferred?.name ?? right.card.id
					)
			)
			.map(({ card }) => ({ ...card, expanded: selection?.package === card.id }));
	});
	const active = $derived(selection && status?.active[selection.package]);
	const runtimeIssue = $derived(
		development && status?.active[development.package]?.origin.kind === 'development'
			? status?.diagnostics.find(
					(item) => item.phase === 'invoke' && item.package === development?.package
				)
			: undefined
	);
	const enabled = $derived(selection && status?.desiredEnabled[selection.package]);
	const approved = $derived(new Set((review?.approved ?? []).map(scopeKey)));
	const previousPermissions = $derived(review?.current?.manifest.permissions ?? []);
	const proposedPermissions = $derived(review?.proposed.manifest.permissions ?? []);
	const developmentPermissions = $derived(
		proposedPermissions
			.filter(({ kind }) => kind !== 'nativeHelper')
			.map(({ kind, scope }) => ({ kind, scope }))
	);
	const removedPermissions = $derived(
		previousPermissions.filter(
			(previous) =>
				!proposedPermissions.some((proposed) => scopeKey(previous) === scopeKey(proposed))
		)
	);
	const stale = $derived(Boolean(review && status && status.epoch !== review.epoch));
	const candidate = $derived(status?.candidate);
	const issue = $derived(
		failure ??
			(view === 'installed' ? catalogFailure : null) ??
			(view === 'development'
				? null
				: (candidate?.diagnostic ??
					status?.diagnostics.find((item) => item.package === selection?.package)))
	);

	function keepStatus(next: ExtensionStatus) {
		status = next;
		if (selection && !next.installed[selection.package]?.includes(selection.digest)) {
			clearSelection();
		}
	}

	function clearSelection() {
		selection = null;
		review = null;
		screenshots = [];
	}

	async function syncCatalog() {
		const key = JSON.stringify(status?.installed ?? {});
		if (key === catalogKey) {
			catalogFailure = null;
			return;
		}
		try {
			const reply = await invokeManager({ kind: 'catalog' });
			if (reply.kind === 'catalog' && key === JSON.stringify(status?.installed ?? {})) {
				listings = reply.listings;
				catalogKey = key;
				catalogFailure = null;
			}
		} catch (error) {
			if (catalogKey !== key) catalogFailure = diagnostic(error);
		}
	}

	async function refresh() {
		if (busy || refreshPending) return;
		refreshPending = true;
		const version = operationVersion;
		try {
			const session = appState.session;
			const reply = await invokeManager({ kind: 'status' });
			if (busy || version !== operationVersion) return;
			if (reply.kind === 'status') {
				keepStatus(reply.status);
				development = reply.development;
			}
			if (view === 'installed') await syncCatalog();
			if (
				!busy &&
				view === 'registry' &&
				status &&
				(status.epoch !== registry?.status.epoch ||
					(session?.projectGeneration != null &&
						String(session.projectGeneration) !== registry?.projectGeneration) ||
					(registry?.projectChoices.length && registryHistory !== session?.currentHistoryStateId))
			) {
				const history = session?.currentHistoryStateId ?? null;
				const result = await invokeManager({ kind: 'registry' });
				if (!busy && result.kind === 'registry') {
					registry = result.report;
					registryHistory = history;
				}
			}
		} catch (error) {
			if (!status) failure = diagnostic(error);
		} finally {
			refreshPending = false;
		}
	}

	async function checkRepositoryUpdates(manual = false) {
		if (!hasRepositories || repositoryCheck) return;
		repositoryCheck = true;
		repositoryMessage = '';
		repositoryIssues = [];
		const key = JSON.stringify(status?.installed ?? {});
		try {
			const reply = await invokeManager({ kind: 'checkRepositoryUpdates' });
			if (reply.kind === 'repositoryUpdates' && key === JSON.stringify(status?.installed ?? {})) {
				repositoryUpdates = reply.updates;
				repositoryIssues = reply.diagnostics;
				onUpdates?.(reply.updates, reply.diagnostics);
				if (manual && !reply.updates.length && !reply.diagnostics.length) {
					repositoryMessage = 'All repository extensions are up to date.';
				}
			}
		} catch (error) {
			const issue = diagnostic(error);
			repositoryMessage = typeof issue === 'string' ? issue : issue.message;
		} finally {
			repositoryCheck = false;
		}
	}

	async function toggleRepositoryForm() {
		showRepositoryForm = !showRepositoryForm;
		if (showRepositoryForm) {
			await tick();
			repositoryInput?.focus();
		}
	}

	function resetRepositoryReleases() {
		releaseRequest += 1;
		releasesLoading = false;
		repositoryReleases = [];
		releaseError = '';
	}

	async function loadRepositoryReleases() {
		const url = repositoryUrl.trim();
		if (!url || offline) return;
		const request = ++releaseRequest;
		releasesLoading = true;
		releaseError = '';
		try {
			const reply = await invokeManager({ kind: 'repositoryReleases', url });
			if (request === releaseRequest && reply.kind === 'repositoryReleases') {
				repositoryReleases = reply.releases;
				if (repositoryVersion && !reply.releases.some(({ version }) => version === repositoryVersion)) {
					releaseError = 'The requested version is not in this release list.';
				}
			}
		} catch (error) {
			if (request === releaseRequest) {
				const issue = diagnostic(error);
				releaseError = typeof issue === 'string' ? issue : issue.message;
			}
		} finally {
			if (request === releaseRequest) releasesLoading = false;
		}
	}

	function openRepository(url: string, version = '') {
		resetRepositoryReleases();
		view = 'installed';
		repositoryUrl = url;
		repositoryVersion = version;
		showRepositoryForm = true;
		void loadRepositoryReleases();
		void tick().then(() => repositoryInput?.focus());
	}

	async function chooseProvider(selection: ExtensionProjectChoice, requested: string | null) {
		const session = appState.session;
		const report = registry;
		if (!session || !report || busy) return;
		busy = true;
		failure = null;
		try {
			await session.sendIntent({
				kind: 'setExtensionProjectChoice',
				contract: selection.contract,
				project_generation: report.projectGeneration,
				registry_epoch: report.status.epoch,
				expected: selection.choice.requested,
				requested
			});
		} catch (error) {
			failure = diagnostic(error);
		} finally {
			try {
				const history = session.currentHistoryStateId;
				const result = await invokeManager({ kind: 'registry' });
				if (result.kind === 'registry') {
					registry = result.report;
					registryHistory = history;
				}
			} catch (error) {
				failure ??= diagnostic(error);
			} finally {
				busy = false;
			}
		}
	}

	function diagnostic(error: unknown): Diagnostic | string {
		if (error && typeof error === 'object' && 'details' in error && 'message' in error) {
			return error as Diagnostic;
		}
		return error instanceof Error ? error.message : String(error);
	}

	function install(target: InstallTarget) {
		void installation({ kind: 'planInstall', target, offline });
	}

	async function installation(
		request: Extract<ExtensionManagerRequest, { kind: 'planInstall' | 'reviseInstall' }> | Commit
	) {
		if (busy || cancelling) return;
		const version = ++operationVersion;
		busy = installing = true;
		if (request.kind === 'reviseInstall') {
			plan = null;
			sourceNeeded = null;
		}
		failure = null;
		message = '';
		confirmation = null;
		cancelResult = null;
		progress = null;
		body.scrollTop = 0;
		try {
			const channel = new Channel<InstallProgress>((event) => {
				if (installing && version === operationVersion) progress = event;
			});
			const reply = await invoke<ExtensionManagerReply>('manage_extensions', {
				request,
				progress: channel
			});
			if (reply.kind === 'status') {
				const target = plan?.target;
				const removal = plan?.removal;
				plan = null;
				clearSelection();
				showRepositoryForm = false;
				repositoryUrl = repositoryVersion = query = '';
				resetRepositoryReleases();
				view = 'installed';
				keepStatus(reply.status);
				development = reply.development;
				message = removal
					? removal.disableOnly
						? 'Selected extensions disabled.'
						: 'Selected extensions removed.'
					: target
						? target + ' and its dependencies are active.'
						: 'Installation complete.';
				catalogKey = '';
				repositoryUpdates = repositoryUpdates.filter(
					(r) =>
						reply.status.installed[r.package] &&
						reply.status.locked?.[r.package]?.version !== r.version &&
						r.package !== target
				);
				repositoryIssues = repositoryIssues.filter((issue) => issue.package !== target);
				await syncCatalog();
			} else if (reply.kind === 'plan' && !(await cancelResult)) {
				plan = reply.review;
			} else if (reply.kind === 'sourceNeeded' && !(await cancelResult)) {
				sourceUrl = '';
				sourceNeeded = reply;
			}
		} catch (error) {
			if (!(await cancelResult)) {
				failure = diagnostic(error);
				if (plan) {
					// A failed confirmation can already have published. Never imply rollback.
					await invokeManager({ kind: 'cancelPlan', plan: plan.plan }).catch(() => undefined);
					plan = null;
				}
			}
		} finally {
			await cancelResult;
			progress = null;
			busy = installing = false;
			await refresh();
		}
	}

	async function cancelInstallation() {
		const reference = progress?.plan ?? plan?.plan ?? sourceNeeded?.plan;
		if (!reference || cancelling || progress?.phase === 'confirming') return;
		cancelling = true;
		cancelResult = invokeManager({ kind: 'cancelPlan', plan: reference }).then(
			() => {
				plan = null;
				sourceNeeded = null;
				message = 'Changes cancelled.';
				return true;
			},
			(error) => {
				// A concurrent cutover owns the final outcome.
				if (!installing) {
					plan = null;
					sourceNeeded = null;
					failure = diagnostic(error);
				}
				return false;
			}
		);
		await cancelResult;
		cancelling = false;
	}

	async function run(request: ExtensionManagerRequest) {
		if (busy) return;
		operationVersion += 1;
		busy = true;
		failure = null;
		message = '';
		confirmation = null;
		const history = appState.session?.currentHistoryStateId ?? null;
		try {
			const reply = await invokeManager(request);
			switch (reply.kind) {
				case 'plan':
					plan = reply.review;
					body.scrollTop = 0;
					break;
				case 'officialCatalog':
					official = reply;
					break;
				case 'status':
					keepStatus(reply.status);
					development = reply.development;
					if (request.kind === 'activate') {
						await loadReview(request.selection);
						await revealCard(request.selection.package);
					} else if (
						selection &&
						(request.kind === 'revoke' ||
							request.kind === 'disable' ||
							request.kind === 'retryConfirmation')
					) {
						await loadReview(selection);
					}
					if (view === 'installed') await syncCatalog();
					break;
				case 'installed':
					keepStatus(reply.status);
					query = '';
					await syncCatalog();
					await loadReview(reply.selection);
					await revealCard(reply.selection.package);
					message = 'Installed and active.';
					break;
				case 'staged':
					keepStatus(reply.status);
					repositoryUpdates = repositoryUpdates.filter(
						({ package: id }) => id !== reply.selection.package
					);
					repositoryIssues = repositoryIssues.filter(
						(item) => item.package !== reply.selection.package
					);
					showRepositoryForm = false;
					repositoryUrl = '';
					view = 'installed';
					query = '';
					await syncCatalog();
					await loadReview(reply.selection);
					await revealCard(reply.selection.package);
					message = 'Review the downloaded revision before enabling it.';
					break;
				case 'review':
					keepReview(reply);
					break;
				case 'registry':
					registry = reply.report;
					registryHistory = history;
					keepStatus(reply.report.status);
					break;
				case 'exported':
					message = reply.directory;
					break;
				case 'cancelled':
				case 'websiteOpened':
					break;
			}
		} catch (error) {
			failure = diagnostic(error);
		} finally {
			busy = false;
			await refresh();
		}
	}

	async function loadReview(next: PackageSelection) {
		if (selection?.digest !== next.digest) {
			clearSelection();
			selection = next;
		}
		const reply = await invokeManager({ kind: 'review', selection: next });
		if (reply.kind === 'review') keepReview(reply);
	}

	function keepReview(reply: Extract<ExtensionManagerReply, { kind: 'review' }>) {
		review = reply.review;
		screenshots = reply.screenshots;
	}

	function inspect(next: PackageSelection) {
		if (busy || (selection?.digest === next.digest && review && !stale)) return;
		selection = next;
		review = null;
		screenshots = [];
		void run({ kind: 'review', selection: next });
	}

	function activate(next: PackageSelection) {
		install({ kind: 'installed', selection: next, promote: false });
	}

	async function revealCard(id: string) {
		await tick();
		document.getElementById('gc-extension-card-' + id)?.scrollIntoView({
			block: 'nearest',
			behavior: duration ? 'smooth' : 'instant'
		});
	}

	function toggleCard(id: string, digest: string) {
		if (busy) return;
		if (selection?.package === id) clearSelection();
		else {
			inspect({ package: id, digest });
			void revealCard(id);
		}
	}

	function chooseView(next: View) {
		view = next;
		if (next === 'registry') void run({ kind: 'registry' });
		else if (next === 'available') void run({ kind: 'officialCatalog' });
		else void refresh();
	}

	async function confirm(next: NonNullable<typeof confirmation>) {
		confirmationTrigger =
			document.activeElement instanceof HTMLElement ? document.activeElement : null;
		confirmation = next;
		await tick();
		cancelConfirmation?.focus();
	}

	function dismissConfirmation() {
		confirmation = null;
		confirmationTrigger?.focus();
	}

	function requestRemoval(packageId: string, disableOnly = false) {
		void run({
			kind: 'planRemove',
			package: packageId,
			disableOnly,
			cascade: false,
			removeOrphans: false
		});
	}

	function requestRevocation(selection: PackageSelection, permission: PermissionScope) {
		void confirm({
			request: {
				kind: 'revoke',
				selection,
				permission: { kind: permission.kind, scope: permission.scope }
			},
			label: 'Revoke Approval',
			question: `Revoke ${permissionLabel(permission)} for this revision?`
		});
	}

	onMount(() => {
		dialog.showModal();
		repositoryUpdates = updates ?? [];
		search?.focus();
		void refresh().then(() => checkRepositoryUpdates());
		const timer = setInterval(() => void refresh(), 1200);
		return () => {
			clearInterval(timer);
			if (reviewing || progress) void cancelInstallation();
		};
	});
</script>

<dialog
	bind:this={dialog}
	aria-labelledby="gc-extension-manager-title"
	aria-busy={busy}
	oncancel={(event) => {
		event.preventDefault();
		if (installing || (reviewing && !busy)) void cancelInstallation();
		else if (!busy) {
			if (confirmation) dismissConfirmation();
			else close();
		}
	}}>
	<header>
		<div class="title">
			<span class="title-icon" aria-hidden="true">{@html extensionIcon}</span>
			<h2 id="gc-extension-manager-title">Extensions</h2>
		</div>
		<button
			type="button"
			disabled={busy || cancelling}
			onclick={() => (reviewing ? cancelInstallation() : close())}
			>{reviewing ? 'Cancel' : 'Close'}</button>
	</header>
	<div class="toolbar view-switch" role="group" aria-label="Extension manager view">
		{#each views as item (item.id)}
			<button
				type="button"
				aria-pressed={view === item.id}
				disabled={busy || reviewing || cancelling}
				onclick={() => chooseView(item.id)}>{item.label}</button>
		{/each}
	</div>
	<div class="body" bind:this={body}>
		{#if installing}
			<div class="empty">
				<h3 role="status">
					{cancelling
						? 'Cancelling…'
						: progress
							? phaseLabels[progress.phase]
							: 'Starting installation…'}
				</h3>
				{#if progress?.requests}
					<p>{progress.requests} requests · {formatSize(Number(progress.bytes))} received</p>
				{/if}
				{#if progress?.phase !== 'confirming'}
					<button
						type="button"
						disabled={cancelling || (!progress && !plan)}
						onclick={cancelInstallation}>Cancel installation</button>
				{/if}
			</div>
		{:else if sourceNeeded}
			{@const missing = sourceNeeded}
			<h3>Choose a source for {missing.package}</h3>
			<p class="notice">{missing.issue.message}</p>
			<p class="notice">
				The publisher is unverified. The host checks the package ID and saves this mapping only if
				you approve the installation.
			</p>
			<form
				class="toolbar repository-form"
				onsubmit={(event) => {
					event.preventDefault();
					void installation({
						kind: 'reviseInstall',
						plan: missing.plan,
						revision: { kind: 'source', package: missing.package, url: sourceUrl.trim() }
					});
				}}>
				<input
					type="url"
					required
					pattern="https://.+"
					maxlength="2048"
					placeholder="https://github.com/owner/repository"
					aria-label={'Git URL for ' + missing.package}
					bind:value={sourceUrl}
					disabled={cancelling} />
				<button type="submit" disabled={cancelling || !sourceUrl.trim()}>Verify source</button>
				{#if missing.hasOptions}
					<button
						type="button"
						disabled={cancelling}
						onclick={() =>
							installation({
								kind: 'reviseInstall',
								plan: missing.plan,
								revision: { kind: 'requiredOnly' }
							})}>Use required packages only</button>
				{/if}
				<button type="button" disabled={cancelling} onclick={cancelInstallation}
					>Cancel changes</button>
			</form>
		{:else if plan?.removal}
			<ExtensionRemovalReview
				review={plan}
				impact={plan.removal}
				busy={busy || cancelling}
				stale={!!status && status.epoch !== plan.plan.epoch}
				revise={run}
				commit={installation}
				cancel={cancelInstallation} />
		{:else if plan}
			<ExtensionInstallReview
				review={plan}
				revise={installation}
				stale={cancelling || (!!status && status.epoch !== plan.plan.epoch)}
				commit={installation}
				cancel={cancelInstallation}
				{permissionLabel} />
		{:else if view === 'registry'}
			{#if registry}<ExtensionRegistry report={registry} {busy} choose={chooseProvider} />{:else}<p>
					Loading registry…
				</p>{/if}
		{:else if view === 'development'}
			<ExtensionDevelopment
				{development}
				active={development ? status?.active[development.package] : undefined}
				{runtimeIssue}
				reviewedPackage={review?.proposed.manifest.id}
				permissions={developmentPermissions}
				{busy}
				start={(packageId, permissions) =>
					run({ kind: 'startDevelopment', package: packageId, permissions })}
				stop={() => run({ kind: 'stopDevelopment' })} />
		{:else}
			<div class="toolbar package-toolbar">
				<input
					bind:this={search}
					bind:value={query}
					type="search"
					aria-label="Search extensions"
					placeholder="Search by name, author, tag, or description"
					spellcheck={false}
					maxlength="160" />
				<div class="toolbar package-tools">
					<label
						><input type="checkbox" bind:checked={offline} disabled={busy} /> Offline install</label>
					<button
						class="extension-action primary"
						type="button"
						disabled={busy}
						onclick={() => install({ kind: 'localFile' })}>
						<span class="action-glyph" aria-hidden="true">{@html installIcon}</span>
						Install from File…
					</button>
					<button
						type="button"
						disabled={busy}
						aria-expanded={showRepositoryForm}
						onclick={toggleRepositoryForm}>Install from Git URL…</button>
					{#if hasRepositories}
						<button
							type="button"
							disabled={busy || repositoryCheck}
							onclick={() => checkRepositoryUpdates(true)}
							>{repositoryCheck ? 'Checking for Updates…' : 'Check for Updates'}</button>
					{/if}
					<button type="button" disabled={busy} onclick={() => run({ kind: 'exportHostSdk' })}
						>Export Host SDK…</button>
				</div>
			</div>
			{#if showRepositoryForm}
				<form
					class="toolbar repository-form"
					onsubmit={(event) => {
						event.preventDefault();
						install({
							kind: 'git',
							url: repositoryUrl.trim(),
							version: repositoryVersion.trim() || undefined
						});
					}}>
					<input
						type="url"
						aria-label="Public GitHub repository URL or other HTTPS Git repository URL"
						placeholder="https://github.com/owner/repository"
						bind:this={repositoryInput}
						bind:value={repositoryUrl}
						oninput={() => {
							repositoryVersion = '';
							resetRepositoryReleases();
						}}
						maxlength="2048"
						required
						disabled={busy} />
					{#if repositoryReleases.length}
						<select aria-label="Published release" bind:value={repositoryVersion} disabled={busy}>
							<option value="">Latest compatible</option>
							{#if repositoryVersion && !repositoryReleases.some(({ version }) => version === repositoryVersion)}
								<option value={repositoryVersion}>{repositoryVersion} · Requested</option>
							{/if}
							{#each repositoryReleases as release (release.version)}
								<option value={release.version}>{release.version}{release.prerelease ? ' · Prerelease' : ''}</option>
							{/each}
						</select>
					{:else}
						<input
							type="text"
							aria-label="Exact release version"
							placeholder="Latest compatible"
							bind:value={repositoryVersion}
							maxlength="128"
							disabled={busy} />
					{/if}
					<button type="button" disabled={busy || offline || releasesLoading || !repositoryUrl.trim()}
						onclick={loadRepositoryReleases}>{releasesLoading ? 'Loading releases…' : 'Browse releases'}</button>
					<button type="submit" disabled={busy || !repositoryUrl.trim()}
						>Download for Review</button>
					<button type="button" disabled={busy} onclick={toggleRepositoryForm}>Cancel</button>
				</form>
				{#if releaseError}<p class="notice error" role="status">{releaseError}</p>{/if}
				<p class="notice">
					Use a GitHub release or a Git server with a golden-releases-v1 branch. Enter an exact
					version to select a prerelease. Check the publisher and digest before approving.
				</p>
			{/if}
			{#if repositoryMessage}<p class="notice" role="status">{repositoryMessage}</p>{/if}
			{#each repositoryIssues as error (error.package)}
				<p class="notice error" role="status">{error.package} · {error.message}</p>
			{/each}
			{#if view === 'available'}
				<OfficialExtensions catalog={official} {query} {busy} {install} />
			{:else if !matches.length}
				<div class="empty" role="status" in:fade={{ duration }}>
					<span class="empty-icon" aria-hidden="true">{@html extensionIcon}</span>
					{#if !status}
						<h3>Loading extensions…</h3>
					{:else if packages.length}
						<h3>No matching extensions</h3>
						<button
							type="button"
							onclick={() => {
								query = '';
								search?.focus();
							}}>Clear search</button>
					{:else}
						<h3>No extensions installed.</h3>
					{/if}
				</div>
			{:else}
				<p class="result-count" role="status">
					{matches.length}{matches.length !== packages.length ? ` of ${packages.length}` : ''} installed
				</p>
				<section class="package-grid" aria-label="Installed extensions">
					{#each matches as card (card.id)}
						{@const expanded = card.expanded}
						{@const preferred = card.preferred}
						{@const latest = card.update}
						{@const remote = card.repositoryUpdate}
						{@const version = preferred?.version}
						{@const action = card.missing
							? 'Repair'
							: remote
								? `Review update to ${remote.version}`
								: latest
									? `Update to ${latest.version}`
									: version
										? `${card.state === 'Disabled' ? 'Enable' : 'Manage'} ${version}`
										: 'Review'}
						<article
							class="package-card"
							data-extension-id={card.id}
							class:expanded
							animate:flip={{ duration }}
							transition:fade={{ duration: duration / 2 }}>
							<ExtensionPackageCard
								id={card.id}
								listing={preferred}
								status={card.state}
								{expanded}
								{busy}
								{action}
								toggle={() => toggleCard(card.id, card.defaultDigest)}
								choose={() => {
									if (card.missing) {
										install({ kind: 'repair', package: card.id });
										return;
									}
									if (remote) {
										install({
											kind: 'update',
											package: card.id,
											version: remote.version
										});
										return;
									}
									const next = latest?.selection ?? {
										package: card.id,
										digest: card.defaultDigest
									};
									if (latest || card.state === 'Disabled') activate(next);
									else {
										inspect(next);
										void revealCard(card.id);
									}
								}}
								openWebsite={() =>
									preferred && run({ kind: 'openWebsite', selection: preferred.selection })}
								remove={() => requestRemoval(card.id)} />
							<div id={'gc-extension-details-' + card.id}>
								{#if expanded && selection}
									<section
										class="revision"
										aria-label="Extension revision"
										transition:slide={{ duration }}>
										<div class="toolbar revision-toolbar">
											<label>
												Installed version
												<select
													disabled={busy}
													value={selection.digest}
													onchange={(event) =>
														inspect({ package: card.id, digest: event.currentTarget.value })}>
													{#each card.options as option (option.digest)}
														<option value={option.digest}>
															{option.version ?? option.digest.slice(0, 12)}{option.version &&
															card.options.some(
																(other) =>
																	other.digest !== option.digest && other.version === option.version
															)
																? ` · ${option.digest.slice(0, 12)}`
																: ''}{option.digest === enabled ? ' · Enabled' : ''}
														</option>
													{/each}
												</select>
											</label>
											{#if status?.repositories?.[card.id] && card.locked?.provenance.kind !== 'official'}
												<button type="button" disabled={busy}
													onclick={() => openRepository(status?.repositories?.[card.id] ?? '', version)}>
													Browse repository versions
												</button>
											{/if}
											{#if card.locked}
												<span
													>{card.locked.root ? 'Direct installation' : 'Dependency'}{card.locked
														.pinned
														? ' · Pinned'
														: ''}</span>
												{#if !card.locked.root && !card.missing}
													<button
														type="button"
														disabled={busy}
														onclick={() =>
															install({
																kind: 'installed',
																selection: { package: card.id, digest: card.locked!.digest },
																promote: true
															})}>Keep as direct installation…</button>
												{/if}
											{/if}
											<button
												type="button"
												disabled={busy}
												onclick={() => install({ kind: 'repair', package: card.id })}
												>Repair missing dependencies…</button>
											{#if card.repository}
												<button
													type="button"
													disabled={busy}
													onclick={() => install({ kind: 'update', package: card.id })}
													>Find compatible update…</button>
											{/if}
											{#if enabled}
												<button
													type="button"
													disabled={busy}
													onclick={() => requestRemoval(card.id, true)}>
													Disable
												</button>
											{/if}
										</div>
										{#if review}
											{@render revisionDetails(selection, review)}
										{:else if busy}
											<p role="status">Loading revision…</p>
										{:else}
											<button type="button" onclick={() => selection && inspect(selection)}
												>Retry Review</button>
										{/if}
									</section>
								{/if}
							</div>
						</article>
					{/each}
				</section>
			{/if}
		{/if}
	</div>
	{#if confirmation || status?.activeButUnsaved || issue || message || (candidate && candidate.phase !== 'failed' && (view !== 'development' || !development))}
		<footer>
			{#if confirmation}
				<div class="confirmation">
					<p>{confirmation.question}</p>
					<div class="toolbar">
						<button type="button" bind:this={cancelConfirmation} onclick={dismissConfirmation}
							>Cancel</button>
						<button
							class="extension-action danger"
							type="button"
							disabled={busy}
							onclick={() => confirmation && run(confirmation.request)}
							>{confirmation.label}</button>
					</div>
				</div>
			{/if}
			{#if status?.activeButUnsaved}
				<p class="notice" role="alert">
					Extensions are active but unsaved. Retry saving before making another change.
				</p>
				<button type="button" disabled={busy} onclick={() => run({ kind: 'retryConfirmation' })}
					>Retry Saving</button>
			{/if}
			{#if candidate && candidate.phase !== 'failed' && (view !== 'development' || !development)}
				<p class="notice" role="status">Candidate {candidate.phase}</p>
			{/if}
			{#if issue}
				<div class="notice error" role="alert">
					{typeof issue === 'string' ? issue : issue.message}
					{#if typeof issue !== 'string' && issue.details.dependencyChain?.length}
						<small>{issue.details.dependencyChain.join(' → ')}</small>
					{/if}
					{#if typeof issue !== 'string' && issue.details.source}
						<small
							>{issue.details.source.file}:{issue.details.source.line}:{issue.details.source
								.column}</small>
					{/if}
					{#if typeof issue !== 'string' && issue.details.recovery}
						<small>{issue.details.recovery}</small>
					{/if}
				</div>
			{/if}
			{#if message}<p class="notice" role="status">{message}</p>{/if}
		</footer>
	{/if}
</dialog>

{#snippet revisionDetails(selection: PackageSelection, review: ExtensionActivationReview)}
	<h3>{review.proposed.manifest.name} {review.proposed.manifest.version}</h3>
	{#if review.current?.manifest.version === review.proposed.manifest.version && review.currentDigest !== review.proposed.digest}
		<p class="notice" role="alert">
			This archive has the same version as the enabled release but different contents. Review the
			new digest and permissions before enabling it.
		</p>
	{/if}
	<div class="revision-columns">
		<div>
			{#if review.proposed.manifest.presentation?.tags?.length}
				<ul class="tags" aria-label="Tags">
					{#each review.proposed.manifest.presentation.tags as tag}<li>{tag}</li>{/each}
				</ul>
			{/if}
			{#if screenshots.length}
				<div class="screenshots" aria-label="Screenshots">
					{#each screenshots as screenshot}
						<figure>
							<img
								src={screenshot.image}
								alt={screenshot.caption}
								loading="lazy"
								decoding="async" />
							<figcaption>{screenshot.caption}</figcaption>
						</figure>
					{/each}
				</div>
			{/if}
			<ExtensionPackageDetails manifest={review.proposed.manifest} />
			<details>
				<summary>Archive details</summary>
				<dl>
					<dt>Package</dt>
					<dd>{selection.package}</dd>
					{#if status?.repositories?.[selection.package]}
						<dt>Update repository</dt>
						<dd>{status.repositories[selection.package]}</dd>
					{:else}
						<dt>Source</dt>
						<dd>Local archive</dd>
					{/if}
					<dt>Selected archive</dt>
					<dd>{review.proposed.digest}</dd>
					<dt>Enabled release</dt>
					<dd>
						{review.current?.manifest.version ??
							(review.currentDigest ? 'Archive unavailable' : 'None')}
					</dd>
					{#if active}
						<dt>Active archive</dt>
						<dd>{active.selection.digest}</dd>
					{/if}
					{#if review.affectedDependents.length}
						<dt>Required dependents</dt>
						<dd>{review.affectedDependents.join(', ')}</dd>
					{/if}
				</dl>
			</details>
		</div>
		<div class="activation">
			<h4>Requested permissions</h4>
			{#if proposedPermissions.some((permission) => permission.kind === 'aiGeneration')}
				<p>
					Generating sends the package’s prompt to your selected provider and may incur API charges.
				</p>
			{/if}
			{#each proposedPermissions as permission (scopeKey(permission))}
				{@const previous = previousPermissions.find(
					(item) => scopeKey(item) === scopeKey(permission)
				)}
				<div class="permission">
					<span class="permission-description">
						{permissionLabel(permission)}
						<small
							>{approved.has(scopeKey(permission)) ? 'Approved' : 'Unapproved'} · {permission.required
								? 'Required'
								: 'Optional'}{review.current && !previous
								? ' · Added'
								: previous?.required !== permission.required && previous
									? ' · Changed'
									: ''}</small>
					</span>
					{#if approved.has(scopeKey(permission))}
						<button
							type="button"
							disabled={busy}
							onclick={() => selection && requestRevocation(selection, permission)}>Revoke…</button>
					{/if}
				</div>
			{:else}
				<p>No permissions requested.</p>
			{/each}
			{#if removedPermissions.length}
				<p>Removed requests: {removedPermissions.map(permissionLabel).join(', ')}</p>
			{/if}
			{#if proposedPermissions.some((permission) => permission.kind === 'nativeHelper')}
				<p>Native helper trust requires separate approval.</p>
			{/if}
			<div class="toolbar">
				{#if stale}
					<button type="button" disabled={busy} onclick={() => selection && inspect(selection)}
						>Review Again</button>
				{:else if active?.selection.digest !== selection.digest}
					<button type="button" disabled={busy} onclick={() => activate(selection)}>
						{enabled && enabled !== selection.digest ? 'Update' : 'Enable'}
					</button>
				{/if}
			</div>
		</div>
	</div>
{/snippet}

<style>
	dialog {
		--extension-muted: rgb(from var(--gc-color-text) r g b / 72%);
		--extension-border: rgb(from var(--gc-color-text) r g b / 14%);
		--extension-motion: 185ms;
		inline-size: min(81rem, calc(100vw - 2.5rem));
		block-size: min(52rem, calc(100dvh - 2.5rem));
		max-inline-size: none;
		max-block-size: none;
		box-sizing: border-box;
		padding: 0;
		overflow: hidden;
		color: var(--gc-color-text);
		background: var(--gc-color-panel);
		border: 1px solid var(--extension-border);
		border-radius: 0.8rem;
		box-shadow: 0 1.4rem 3rem rgb(0 0 0 / 35%);
		font: inherit;
	}
	dialog[open] {
		display: flex;
		flex-direction: column;
		animation: manager-enter var(--extension-motion) ease-out;
	}
	dialog::backdrop {
		background: rgb(9 14 21 / 67%);
		backdrop-filter: blur(0.25rem);
	}
	@keyframes manager-enter {
		from {
			opacity: 0;
			transform: translateY(0.4rem) scale(0.99);
		}
		to {
			opacity: 1;
			transform: none;
		}
	}
	header,
	.title,
	.toolbar,
	.permission,
	.confirmation {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0.55rem;
	}
	header {
		justify-content: space-between;
		padding: 0.9rem 1.25rem 0.55rem;
	}
	.title-icon,
	.empty-icon,
	.action-glyph {
		display: inline-grid;
		place-items: center;
		color: var(--gc-color-focus);
	}
	.title-icon :global(svg) {
		width: 1.1rem;
		fill: currentColor;
	}
	.empty-icon :global(svg) {
		width: 1.7rem;
		fill: currentColor;
	}
	.action-glyph :global(svg) {
		width: 0.8rem;
		height: 0.8rem;
	}
	h2,
	h3,
	h4,
	p {
		margin: 0;
	}
	h2 {
		font-size: 1.12rem;
	}
	h3 {
		font-size: 1rem;
		overflow-wrap: anywhere;
	}
	h4 {
		font-size: 0.9rem;
	}
	.view-switch {
		padding: 0 1.25rem 0.55rem;
		gap: 0.25rem;
		border-block-end: 1px solid var(--extension-border);
	}
	.view-switch button {
		background: transparent;
		border-color: transparent;
		color: var(--extension-muted);
	}
	.view-switch button[aria-pressed='true'] {
		background: rgb(from var(--gc-color-accent) r g b / 18%);
		border-color: rgb(from var(--gc-color-focus) r g b / 30%);
		color: var(--gc-color-text);
	}
	.body {
		flex: 1;
		min-block-size: 0;
		padding: 1rem 1.25rem 1.25rem;
		overflow: auto;
		scrollbar-gutter: stable;
		overscroll-behavior: contain;
	}
	.package-toolbar {
		justify-content: space-between;
		gap: 0.75rem;
	}
	.package-toolbar input {
		flex: 1 1 18rem;
		min-inline-size: 0;
		max-inline-size: 29rem;
	}
	.package-tools {
		margin-inline-start: auto;
	}
	.repository-form {
		margin-block-start: 0.65rem;
	}
	.repository-form input[type='url'] {
		flex: 1 1 20rem;
		min-inline-size: 0;
	}
	.result-count {
		margin-block: 0.9rem 0.45rem;
		color: var(--extension-muted);
		font-size: 0.77rem;
	}
	.package-grid {
		display: grid;
		grid-template-columns: repeat(auto-fill, minmax(min(100%, 17.5rem), 1fr));
		gap: 0.75rem;
		align-items: stretch;
	}
	.package-card {
		min-inline-size: 0;
		min-block-size: 10.1rem;
		display: flex;
		flex-direction: column;
		border: 1px solid var(--extension-border);
		border-radius: 0.6rem;
		background: rgb(from var(--gc-color-text) r g b / 3%);
		transition:
			background-color var(--extension-motion),
			border-color var(--extension-motion),
			box-shadow var(--extension-motion),
			translate var(--extension-motion);
	}
	.package-card:hover,
	.package-card:focus-within {
		background: rgb(from var(--gc-color-text) r g b / 6%);
		border-color: rgb(from var(--gc-color-focus) r g b / 43%);
	}
	.package-card:not(.expanded):hover {
		translate: 0 -0.12rem;
		box-shadow: 0 0.35rem 0.8rem rgb(0 0 0 / 16%);
	}
	.package-card.expanded,
	.package-card:has(.revision) {
		grid-column: 1 / -1;
	}
	.package-card.expanded {
		min-block-size: 0;
		border-color: rgb(from var(--gc-color-focus) r g b / 45%);
	}
	.empty {
		display: grid;
		min-block-size: 15rem;
		place-content: center;
		justify-items: center;
		gap: 0.65rem;
		margin-block-start: 1rem;
		padding: 1.25rem;
		border: 1px dashed var(--extension-border);
		border-radius: 0.65rem;
		text-align: center;
	}
	.notice,
	small,
	dt,
	figcaption,
	.activation > p {
		color: var(--extension-muted);
	}
	.revision {
		padding: 0.9rem;
	}
	.revision-toolbar {
		justify-content: space-between;
		margin-block-end: 0.85rem;
	}
	.revision-toolbar label {
		display: flex;
		align-items: center;
		flex-wrap: wrap;
		gap: 0.4rem;
		color: var(--extension-muted);
	}
	.revision-toolbar select {
		max-inline-size: min(20rem, 65vw);
	}
	.revision-columns {
		display: grid;
		grid-template-columns: minmax(0, 3fr) minmax(16rem, 2fr);
		gap: 1rem;
		margin-block-start: 0.65rem;
	}
	.activation {
		display: grid;
		align-self: start;
		align-content: start;
		gap: 0.6rem;
		padding: 0.7rem;
		border: 1px solid var(--extension-border);
		border-radius: 0.45rem;
		background: rgb(from var(--gc-color-panel) r g b / 70%);
	}
	.tags {
		display: flex;
		flex-wrap: wrap;
		gap: 0.35rem;
		margin: 0 0 0.65rem;
		padding: 0;
		list-style: none;
	}
	.tags li {
		padding: 0.15rem 0.45rem;
		border-radius: 0.3rem;
		color: var(--extension-muted);
		background: rgb(from var(--gc-color-text) r g b / 8%);
		font-size: 0.73rem;
	}
	.screenshots {
		display: grid;
		grid-template-columns: repeat(auto-fit, minmax(min(100%, 11rem), 1fr));
		gap: 0.55rem;
	}
	figure {
		margin: 0;
		min-inline-size: 0;
		border-radius: 0.4rem;
		border: 1px solid var(--extension-border);
		overflow: hidden;
	}
	figure img {
		display: block;
		inline-size: 100%;
		block-size: clamp(6rem, 22vh, 12rem);
		object-fit: contain;
		background: var(--gc-color-panel);
	}
	figcaption {
		padding: 0.35rem 0.5rem;
		border-block-start: 1px solid var(--extension-border);
		font-size: 0.75rem;
		overflow-wrap: anywhere;
	}
	details summary {
		color: var(--extension-muted);
		cursor: pointer;
	}
	dl {
		display: grid;
		grid-template-columns: auto minmax(0, 1fr);
		gap: 0.25rem 0.6rem;
	}
	dd {
		margin: 0;
		overflow-wrap: anywhere;
	}
	.permission {
		justify-content: space-between;
	}
	.permission-description {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0.35rem;
		overflow-wrap: anywhere;
	}
	button,
	select,
	input[type='search'],
	input[type='url'],
	.repository-form input[type='text'],
	dialog :global(.extension-action) {
		min-block-size: 1.8rem;
		box-sizing: border-box;
		padding: 0.32rem 0.58rem;
		font: inherit;
		font-size: 0.79rem;
		color: inherit;
		background: rgb(from var(--gc-color-text) r g b / 6%);
		border: 1px solid var(--extension-border);
		border-radius: 0.35rem;
		transition:
			background-color var(--extension-motion),
			border-color var(--extension-motion),
			opacity var(--extension-motion),
			box-shadow var(--extension-motion);
	}
	button,
	dialog :global(.extension-action) {
		cursor: pointer;
	}
	input[type='search'] {
		padding-inline: 0.7rem;
		min-block-size: 2rem;
	}
	input[type='search']::placeholder {
		color: var(--extension-muted);
	}
	input[type='search']:focus {
		border-color: rgb(from var(--gc-color-focus) r g b / 70%);
		box-shadow: 0 0 0 0.15rem rgb(from var(--gc-color-focus) r g b / 13%);
	}
	button:hover:enabled,
	dialog :global(.extension-action:hover:enabled) {
		background: rgb(from var(--gc-color-text) r g b / 13%);
		border-color: rgb(from var(--gc-color-focus) r g b / 46%);
	}
	dialog :global(:focus-visible) {
		outline: 1px solid var(--gc-color-focus);
		outline-offset: 0.12rem;
	}
	dialog :global(.extension-action.primary) {
		background: rgb(from var(--gc-color-accent) r g b / 23%);
		border-color: rgb(from var(--gc-color-focus) r g b / 35%);
	}
	dialog :global(.extension-action.primary:hover:enabled) {
		background: rgb(from var(--gc-color-accent) r g b / 38%);
	}
	dialog :global(.extension-action.icon-button) {
		display: inline-grid;
		place-items: center;
		inline-size: 1.8rem;
		padding: 0;
		color: var(--extension-muted);
	}
	dialog :global(.extension-action.danger:hover:enabled) {
		color: rgb(255 184 161);
		border-color: rgb(214 120 96 / 60%);
		background: rgb(125 49 35 / 28%);
	}
	button:disabled,
	select:disabled,
	dialog :global(.extension-action:disabled) {
		opacity: 0.55;
		cursor: default;
	}
	footer {
		display: grid;
		gap: 0.45rem;
		padding: 0.65rem 1.25rem;
		border-block-start: 1px solid var(--extension-border);
		font-size: 0.8rem;
		max-block-size: 25%;
		overflow: auto;
	}
	footer > button {
		justify-self: start;
	}
	.confirmation {
		justify-content: space-between;
	}
	.notice {
		overflow-wrap: anywhere;
	}
	.error {
		color: rgb(255 184 161);
	}
	.error small {
		display: block;
	}
	@media (max-width: 47rem) {
		.revision-columns {
			grid-template-columns: minmax(0, 1fr);
		}
		.package-tools {
			margin-inline-start: 0;
		}
	}
	@media (max-width: 34rem) {
		dialog {
			inline-size: calc(100vw - 1rem);
			block-size: calc(100dvh - 1rem);
		}
		header,
		.view-switch,
		.body,
		footer {
			padding-inline: 0.7rem;
		}
	}
	@media (prefers-reduced-motion: reduce) {
		dialog {
			--extension-motion: 0ms;
		}
	}
</style>
