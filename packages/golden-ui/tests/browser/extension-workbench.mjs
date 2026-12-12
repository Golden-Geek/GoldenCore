import assert from 'node:assert/strict';
import { resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { chromium } from 'playwright-core';
import { build } from 'vite';
import { svelte } from '@sveltejs/vite-plugin-svelte';

export async function buildWorkbenchFixtures(directory) {
	for (const fixture of ['extension-workbench', 'extension-panel']) {
		const root = fileURLToPath(new URL(`./fixture/${fixture}/`, import.meta.url));
		await build({
			configFile: false,
			root,
			base: './',
			plugins: fixture === 'extension-workbench' ? [svelte()] : [],
			logLevel: 'warn',
			build: {
				outDir: resolve(directory, fixture),
				emptyOutDir: true,
				rollupOptions:
					fixture === 'extension-panel'
						? { output: { entryFileNames: 'assets/panel.js' } }
						: undefined
			}
		});
	}
}

export async function exerciseWorkbench(page, base, projectPath) {
	const errors = [];
	const recordError = (error) => {
		errors.push(error.message);
		console.error(error.message);
	};
	page.on('pageerror', recordError);
	try {
		page.setDefaultTimeout(10000);
		const [catalog] = await Promise.all([
			page.waitForResponse(
				(response) =>
					response.request().method() === 'POST' &&
					response.url().endsWith('/api/ui/extension-panels')
			),
			page.goto(base)
		]);
		await page.waitForFunction(() => window.extensionWorkbenchFixture?.ready);
		assert.equal(catalog.status(), 200);
		assert.equal((await catalog.json())[0]?.id, 'golden.fixture:editor');
		await page.evaluate(() => window.extensionWorkbenchFixture.addCounter());
		await page.waitForFunction(() => window.extensionWorkbenchFixture.selectCounter());
		await page.getByRole('button', { name: 'Add panel in this group' }).click();
		const extensionMenu = page.getByText('Extensions', { exact: true });
		try {
			await extensionMenu.hover();
		} catch (error) {
			console.error('Panel menu contents:', await page.getByRole('menu').allTextContents());
			throw error;
		}
		await page.getByText('Counter Editor', { exact: true }).click();
		const iframe = page.locator('iframe[title="Counter Editor"]');
		assert.equal(await iframe.getAttribute('sandbox'), 'allow-scripts');
		const frame = page.frameLocator('iframe[title="Counter Editor"]');
		const count = frame.locator('#count');
		const step = frame.locator('#step');
		const result = frame.locator('#result');
		const countEquals = (value) => count.and(frame.getByText(value, { exact: true })).waitFor();
		const stepEquals = (value) => step.and(frame.getByText(value, { exact: true })).waitFor();
		const resultMatches = async (value) => {
			try {
				await result.and(frame.getByText(value, { exact: typeof value === 'string' })).waitFor();
			} catch (error) {
				console.error('Panel result:', await result.allTextContents());
				throw error;
			}
		};
		await countEquals('1');
		await stepEquals('2');
		await frame.getByRole('button', { name: 'Set count to 7' }).click();
		await countEquals('7');
		await stepEquals('3');
		await page.waitForFunction(
			() => window.extensionWorkbenchFixture.count.param.value.value === 7
		);
		await frame.getByRole('button', { name: 'Select Count' }).click();
		await resultMatches('Applied');
		await page.waitForFunction(
			() => window.extensionWorkbenchFixture.selectedPath === 'settings/count'
		);
		await page.evaluate(() => window.extensionWorkbenchFixture.undo());
		await countEquals('1');
		await stepEquals('2');
		await page.evaluate(() => window.extensionWorkbenchFixture.redo());
		await countEquals('7');
		await stepEquals('3');
		await frame.getByRole('button', { name: 'Append Batch' }).click();
		await resultMatches(/^"[0-9a-f-]{36}"$/);
		const row = JSON.parse(await result.textContent());
		const awaitPoint = (uuid) => {
			const point = window.extensionWorkbenchFixture.recordPoint(uuid);
			return point?.kind === 'vec3' && point.value.join(',') === '0.25,0.5,0.75';
		};
		await page.waitForFunction(awaitPoint, row);
		await page.evaluate(() => window.extensionWorkbenchFixture.undo());
		await page.waitForFunction(
			(uuid) => window.extensionWorkbenchFixture.recordPoint(uuid) === null,
			row
		);
		await page.evaluate(() => window.extensionWorkbenchFixture.redo());
		await page.waitForFunction(awaitPoint, row);
		await frame.getByRole('button', { name: 'Run bounded operation' }).click();
		await resultMatches(/fuel|budget|guest/i);
		await frame.getByRole('button', { name: 'Run echo' }).click();
		await resultMatches('{"answer":42}');
		await frame.getByRole('button', { name: 'Run undeclared operation' }).click();
		await resultMatches(/no access/);
		await page
			.locator('.gc-dv-tab-label')
			.filter({ hasText: /^Outliner$/ })
			.click();
		await frame.locator('body[data-visible="false"]').waitFor({ state: 'attached' });
		await page
			.locator('.gc-dv-tab-label')
			.filter({ hasText: /^Counter Editor$/ })
			.click();
		await frame.locator('body[data-visible="true"]').waitFor({ state: 'attached' });
		await countEquals('7');
		await frame.getByRole('button', { name: 'Run echo' }).click();
		await resultMatches('{"answer":42}');
		assert.equal(
			await count.evaluate(() => {
				try {
					void window.parent.document;
					return false;
				} catch {
					return true;
				}
			}),
			true
		);
		await page.evaluate(() => window.extensionWorkbenchFixture.openBoundPanel());
		await countEquals('7');
		const originalSrc = await iframe.getAttribute('src');
		await page.reload();
		await page.waitForFunction(() => window.extensionWorkbenchFixture?.ready);
		await page.waitForFunction(() => window.extensionWorkbenchFixture.selectCounter());
		await countEquals('7');
		assert.notEqual(await iframe.getAttribute('src'), originalSrc);
		if (projectPath) {
			await page.evaluate((path) => window.extensionWorkbenchFixture.save(path), projectPath);
			assert.deepEqual(errors, []);
			return page.evaluate(() => window.extensionWorkbenchFixture.counter);
		}
		const generation = await page.evaluate(() => window.extensionWorkbenchFixture.generation);
		await page.evaluate(() => window.extensionWorkbenchFixture.newProject());
		await page.waitForFunction(
			(previous) => window.extensionWorkbenchFixture.generation > previous,
			generation
		);
		await countEquals('No Counter selected');
		assert.deepEqual(errors, []);
	} finally {
		page.off('pageerror', recordError);
	}
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
	const [action, value] = process.argv.slice(2);
	if (action === 'build') {
		await buildWorkbenchFixtures(value);
	} else if (action === 'check') {
		const browser = await chromium.launch({
			headless: true,
			...(process.env.GOLDEN_UI_BROWSER_PATH
				? { executablePath: process.env.GOLDEN_UI_BROWSER_PATH }
				: { channel: process.platform === 'win32' ? 'msedge' : undefined })
		});
		try {
			const page = await browser.newPage({ viewport: { width: 1200, height: 900 } });
			await exerciseWorkbench(page, value);
			console.log(`Golden extension workbench passed on Chromium ${await browser.version()}`);
		} finally {
			await browser.close();
		}
	} else {
		throw new Error('Expected build <output directory> or check <server URL>');
	}
}
