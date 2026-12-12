import assert from 'node:assert/strict';
import { execFile, spawn } from 'node:child_process';
import { once } from 'node:events';
import { copyFile, mkdir, mkdtemp, realpath, rename, rm, writeFile } from 'node:fs/promises';
import { createServer } from 'node:net';
import { tmpdir } from 'node:os';
import { basename, dirname, join, resolve } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { promisify } from 'node:util';
import { chromium } from 'playwright-core';
import { buildWorkbenchFixtures, exerciseWorkbench } from './extension-workbench.mjs';

assert.equal(process.platform, 'win32', 'This fixture uses Golden’s Windows WebView2 automation');
assert(process.argv[2], 'Pass the debug extension_desktop_fixture executable');
const sourceBinary = resolve(process.argv[2]);
const prefix = 'golden-extension-desktop-';
const temp = await realpath(tmpdir());
const root = await mkdtemp(join(temp, prefix));
const binary = join(root, 'extension_desktop_fixture.exe');
const appData = join(root, 'data');
const archive = join(root, 'counter.golden-extension');
const projectPath = join(root, 'counter.json');
const environment = {
	...process.env,
	APPDATA: appData,
	GOLDEN_EXTENSION_FIXTURE_ROOT: root,
	GC_UI_FRONTEND_URL: ''
};
const runCommand = (args) =>
	promisify(execFile)(binary, args, { env: environment, windowsHide: true, timeout: 20000 });

async function reserveListener() {
	const listener = createServer().listen(0, '127.0.0.1');
	await once(listener, 'listening');
	return listener;
}

async function withHost(name, desktop, check) {
	const directory = join(root, name);
	await mkdir(directory);
	const sentinel = join(directory, 'stop');
	const listeners = await Promise.all(Array.from({ length: desktop ? 2 : 1 }, reserveListener));
	const [hostPort, debugPort] = listeners.map((listener) => listener.address().port);
	await Promise.all(listeners.map((listener) => new Promise((resolve) => listener.close(resolve))));
	const base = `http://127.0.0.1:${hostPort}`;
	const debug = `http://127.0.0.1:${debugPort}`;
	const child = spawn(
		binary,
		[
			'--no-remote',
			'--automation-shutdown-file',
			sentinel,
			...(desktop ? ['--automation-webview-debug-port', String(debugPort)] : ['--headless'])
		],
		{
			windowsHide: true,
			env: {
				...environment,
				GC_UI_BIND: `127.0.0.1:${hostPort}`,
				WEBVIEW2_USER_DATA_FOLDER: join(directory, 'webview')
			},
			stdio: ['ignore', 'pipe', 'pipe']
		}
	);
	let log = '';
	for (const stream of [child.stdout, child.stderr]) {
		stream.setEncoding('utf8');
		stream.on('data', (data) => {
			log = (log + data).slice(-20000);
		});
	}
	const exited = once(child, 'close');
	let browser;
	try {
		const url = desktop ? `${debug}/json/version` : `${base}/api/ui/health`;
		const deadline = Date.now() + 30000;
		while (child.exitCode === null && Date.now() < deadline) {
			const response = await fetch(url, { signal: AbortSignal.timeout(500) }).catch(() => null);
			if (response?.ok) {
				if (desktop) browser = await chromium.connectOverCDP(debug, { timeout: 5000 });
				return await check({ base, browser });
			}
			await delay(100);
		}
		throw new Error('The fixture host did not become ready');
	} catch (error) {
		console.error(`${name} host log:\n${log}`);
		throw error;
	} finally {
		try {
			if (child.exitCode === null) await writeFile(sentinel, 'stop');
			const outcome = await Promise.race([exited, delay(7000, null, { ref: false })]);
			assert.equal(outcome?.[0], 0, `${name} must exit through the host sentinel\n${log}`);
		} finally {
			if (child.exitCode === null) child.kill();
			await exited.catch(() => {});
			await browser?.close().catch(() => {});
		}
	}
}

async function mainPage(browser) {
	const pages = browser.contexts().flatMap((context) => context.pages());
	assert.equal(pages.length, 1, 'Expected one native workbench window');
	const [page] = pages;
	page.setDefaultTimeout(10000);
	await page.waitForFunction(() => window.extensionWorkbenchFixture?.ready);
	return page;
}

async function checkNativeAuthority(page) {
	const maximized = () =>
		page.evaluate(() => window.__TAURI_INTERNALS__.invoke('window_is_maximized'));
	const toggle = () =>
		page.evaluate(() => window.__TAURI_INTERNALS__.invoke('window_toggle_maximize'));
	const waitForWindowState = (expected) =>
		page.waitForFunction(
			async (value) => (await window.__TAURI_INTERNALS__.invoke('window_is_maximized')) === value,
			expected
		);
	const before = await maximized();
	assert.equal(typeof before, 'boolean');
	await toggle();
	await waitForWindowState(!before);
	await toggle();
	await waitForWindowState(before);
	const result = await page
		.frameLocator('iframe[title="Counter Editor"]')
		.locator('body')
		.evaluate(async () => {
			if (typeof window.__TAURI_INTERNALS__?.invoke !== 'function') return 'unavailable';
			return Promise.race([
				Promise.resolve()
					.then(() => window.__TAURI_INTERNALS__.invoke('window_toggle_maximize'))
					.then(
						() => 'applied',
						() => 'rejected'
					),
				new Promise((resolve) => setTimeout(() => resolve('unanswered'), 800))
			]);
		});
	assert.notEqual(result, 'applied', 'The extension iframe could invoke a native window command');
	assert.equal(
		await maximized(),
		before,
		'The fixture window changed state from an extension iframe'
	);
	return result;
}

async function reopen(page) {
	await page.evaluate((path) => window.extensionWorkbenchFixture.open(path), projectPath);
	return page.evaluate(() => window.extensionWorkbenchFixture.counter);
}

try {
	await copyFile(sourceBinary, binary);
	// Cargo examples use a sidecar manifest for the Common Controls dependency of the native host.
	await copyFile(
		new URL(
			'../../../../crates/golden_core/tests/fixtures/extension-workbench/windows.manifest',
			import.meta.url
		),
		`${binary}.manifest`
	);
	await buildWorkbenchFixtures(root);
	await runCommand(['--pack-fixture']);
	const install = () => runCommand(['--install-extension', archive]);
	await install();
	const authored = await withHost('desktop-author', true, async ({ base, browser }) => {
		const page = await mainPage(browser);
		const counter = await exerciseWorkbench(page, base, projectPath);
		assert.deepEqual(counter, { uuid: counter.uuid, count: 7, step: 3, available: true });
		const scope = await checkNativeAuthority(page);
		console.log(
			`Native workbench passed on WebView2 ${await browser.version()} (guest native command ${scope})`
		);
		return counter;
	});
	const installed = join(
		appData,
		'Golden Extension Workbench Fixture',
		'extensions',
		'golden.fixture'
	);
	await rename(installed, join(root, 'offline-package'));
	await withHost('desktop-without-package', true, async ({ browser }) => {
		const page = await mainPage(browser);
		assert.deepEqual(await reopen(page), { ...authored, available: false });
		await page
			.getByText('Install the package for golden.fixture:editor to restore this panel.')
			.waitFor();
		assert.equal(await page.locator('iframe[title="Counter Editor"]').count(), 0);
	});
	await install();
	await withHost('desktop-after-reinstall', true, async ({ browser }) => {
		const page = await mainPage(browser);
		assert.deepEqual(await reopen(page), authored);
		await page.evaluate(() => window.extensionWorkbenchFixture.selectCounter());
		const panel = page.frameLocator('iframe[title="Counter Editor"]');
		await panel.getByText('7', { exact: true }).waitFor();
		await panel.locator('body[data-visible="true"]').waitFor();
		await panel.getByRole('button', { name: 'Run echo' }).press('Enter');
		await panel.getByText('{"answer":42}', { exact: true }).waitFor();
	});
	await withHost('headless-after-reinstall', false, async ({ base }) => {
		let token;
		const post = async (path, body) => {
			const response = await fetch(`${base}/api/ui/${path}`, {
				method: 'POST',
				signal: AbortSignal.timeout(5000),
				headers: {
					'content-type': 'application/json',
					'x-gc-ui-client-instance': 'extension-desktop-fixture',
					...(token ? { authorization: `Bearer ${token}` } : {})
				},
				body: JSON.stringify(body)
			});
			assert(response.ok, `${path} failed with HTTP ${response.status}`);
			return response.json();
		};
		token = (await post('session', {})).token;
		await post('project-load', { path: projectPath });
		const snapshot = await post('snapshot', {});
		const counter = snapshot.nodes.find((node) => node.uuid === authored.uuid);
		assert.equal(counter?.extension.available, true);
		const countField = (snapshot) =>
			snapshot.nodes.find((node) => node.decl_id === 'settings/count');
		const count = countField(snapshot);
		assert.deepEqual(count?.data.param.value, { Int: 7 });
		const editId = 'headless-counter';
		const edits = await post('intent/batch', [
			{ kind: 'beginEdit', client_edit_id: editId, label: 'Headless Counter' },
			{ kind: 'setParam', node: count.node_id, value: { Int: 9 }, behaviour: 'Coalesce' },
			{ kind: 'endEdit', client_edit_id: editId }
		]);
		assert.equal(edits.length, 3);
		assert(
			edits.every((ack) => ack.success),
			JSON.stringify(edits)
		);
		assert.deepEqual(countField(await post('snapshot', {})).data.param.value, { Int: 9 });
		assert((await post('intent', { kind: 'undo' })).success);
		assert.deepEqual(countField(await post('snapshot', {})).data.param.value, { Int: 7 });
		assert((await post('intent', { kind: 'redo' })).success);
		assert.deepEqual(countField(await post('snapshot', {})).data.param.value, { Int: 9 });
		const reply = await post('extension-operation', {
			project_generation: snapshot.project_generation,
			operation: 'golden.fixture:echo',
			input: { answer: 42 }
		});
		assert.deepEqual(reply.value, { answer: 42 });
	});
	console.log('Native save, missing package, reinstall, and headless recovery passed');
} finally {
	const target = resolve(root);
	assert.equal(dirname(target), temp);
	assert(basename(target).startsWith(prefix));
	await rm(target, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
}
