import assert from 'node:assert/strict';
import { resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { build, preview } from 'vite';
import { svelte } from '@sveltejs/vite-plugin-svelte';
import { chromium } from 'playwright-core';

const root = fileURLToPath(new URL('./fixture/', import.meta.url));
const outDir = fileURLToPath(
	new URL('../../../../target/qualification/installation/', import.meta.url)
);
const config = { root, configFile: false, logLevel: 'warn' };
await build({
	...config,
	plugins: [svelte({ configFile: false })],
	build: {
		outDir,
		emptyOutDir: true,
		rolldownOptions: { input: resolve(root, 'installation.html') }
	}
});
const server = await preview({
	...config,
	build: { outDir },
	preview: { host: '127.0.0.1', port: 0 }
});
let browser;
try {
	browser = await chromium.launch({
		headless: true,
		...(process.env.GOLDEN_UI_BROWSER_PATH
			? { executablePath: process.env.GOLDEN_UI_BROWSER_PATH }
			: { channel: process.platform === 'win32' ? 'msedge' : undefined })
	});
	const page = await browser.newPage({ viewport: { width: 980, height: 740 } });
	const errors = [];
	page.on('pageerror', (error) => errors.push(error.message));
	page.setDefaultTimeout(5000);
	await page.goto('http://127.0.0.1:' + server.httpServer.address().port + '/installation.html');
	const button = (name) => page.getByRole('button', { name, exact: true });
	const calls = (kind) =>
		page.evaluate((kind) => window.calls.filter((r) => r.kind === kind), kind);
	await button('Available').click();
	await page.getByRole('combobox').selectOption('1.1.0');
	await button('Review install…').click();
	const review = page.getByRole('region', { name: 'Review installation' });
	await review.waitFor();
	assert.deepEqual((await calls('planInstall'))[0].target, {
		kind: 'official',
		package: 'lab.add',
		version: '1.1.0'
	});
	assert.equal(await review.locator('summary').count(), 3);
	assert.equal(await review.locator('details details details').count(), 1);
	assert.match(await review.innerText(), /Required by lab.core \^1, lab.add >=1/);
	assert.match(await review.innerText(), /Unverified publisher/);
	assert.match(await review.innerText(), /Official · Example Studio/);
	await review.locator('summary').first().click();
	assert.equal(await review.getByRole('checkbox').count(), 0);
	await review.locator('summary').first().click();
	const optional = review.getByRole('checkbox', { name: /Include optional dependency lab.extra/ });
	assert.equal(await optional.isChecked(), false);
	await optional.click();
	await button('Use required packages only').click();
	await optional.waitFor();
	assert.equal(await optional.isChecked(), false);
	await optional.click();
	await page.getByLabel('Git URL for lab.extra').fill('https://code.example.test/extra');
	await button('Verify source').click();
	await optional.waitFor();
	assert.ok(await optional.isChecked());
	assert.equal(await review.locator('summary').count(), 4);
	assert.match(await review.innerText(), /code.example.test\/extra/);
	assert.equal((await calls('reviseInstall')).at(-1).plan.id, 'missing');
	await button('Decline').click();
	await review.waitFor({ state: 'detached' });
	assert.equal((await calls('commitPlan')).length, 0);
	await button('Install from Git URL…').click();
	await page
		.getByRole('textbox', { name: /Public GitHub/ })
		.fill('https://code.example.test/add.git');
	await page.getByLabel('Exact release version').fill('2.0.0-rc.1');
	await button('Download for Review').click();
	await page.getByText('2 requests · 2.0 KiB received').waitFor();
	assert.equal((await calls('planInstall'))[1].target.version, '2.0.0-rc.1');
	await button('Cancel installation').click();
	await page.getByText('Changes cancelled.').waitFor();
	assert.equal((await calls('cancelPlan')).length, 2);
	assert.equal((await calls('commitPlan')).length, 0);
	await button('Install from File…').click();
	await review.waitFor();
	assert.match(await review.innerText(), /Local file/);
	const commit = button('Install and enable');
	assert.ok(await commit.isDisabled());
	assert.ok(await review.getByRole('checkbox', { name: /Already approved/ }).isDisabled());
	assert.match(await review.innerText(), /native\/helper.exe/);
	assert.doesNotMatch(await review.innerText(), /linux-x64/);
	const grants = review.getByRole('checkbox', { name: /file · preview/ });
	await grants.first().check();
	assert.equal(await grants.last().isChecked(), false);
	await grants.last().check();
	assert.ok(await commit.isDisabled());
	await review.getByRole('checkbox', { name: /Re-enable/ }).check();
	assert.ok(await commit.isDisabled());
	await review.getByRole('checkbox', { name: /Trust native executable/ }).check();
	assert.ok(await commit.isEnabled());
	if (process.env.GOLDEN_INSTALL_SCREENSHOT)
		await page.screenshot({ path: process.env.GOLDEN_INSTALL_SCREENSHOT });
	await commit.click();
	await page.getByText('lab.add and its dependencies are active.').waitFor();
	const requests = await calls('commitPlan');
	assert.equal(requests.length, 1);
	assert.equal(requests[0].native.length, 1);
	assert.equal(requests[0].native[0].target.executable.sha256, 'f'.repeat(64));
	assert.deepEqual(
		requests[0].approvals.map(({ selection, grants, reenable }) => [
			selection.package,
			grants,
			reenable
		]),
		[
			['lab.base', [{ kind: 'file', scope: 'preview' }], true],
			['lab.core', [{ kind: 'file', scope: 'preview' }], false],
			['lab.add', [], false]
		]
	);
	await page.goto(page.url() + '?managed');
	await button('Review update to 2.0.0').click();
	await review.waitFor();
	assert.deepEqual((await calls('planInstall'))[0].target, {
		kind: 'update',
		package: 'lab.add',
		version: '2.0.0'
	});
	await button('Decline').click();
	await button('Details for core').click();
	await button('Repair missing dependencies…').click();
	await review.waitFor();
	assert.deepEqual((await calls('planInstall'))[1].target, { kind: 'repair', package: 'lab.core' });
	await button('Decline').click();
	await button('Keep as direct installation…').click();
	await review.waitFor();
	assert.equal((await calls('planInstall'))[2].target.promote, true);
	await button('Decline').click();
	await button('Disable').click();
	assert.ok(await button('Disable 2 extensions').isDisabled());
	await button('Cancel changes').click();
	await button('Remove core').click();
	const removal = page.getByRole('region', { name: 'Review affected extensions' });
	await removal.waitFor();
	assert.ok(await button('Remove 2 extensions').isDisabled());
	assert.equal(await removal.getByText('Keep', { exact: true }).count(), 1);
	await removal.getByRole('checkbox', { name: /dependent extension first/ }).check();
	await button('Remove 2 extensions').waitFor();
	assert.ok(await button('Remove 2 extensions').isEnabled());
	await removal.getByRole('checkbox', { name: /unused dependencies/ }).check();
	await button('Remove 3 extensions').waitFor();
	assert.deepEqual(await removal.locator('li strong').allTextContents(), [
		'lab.add',
		'lab.core',
		'lab.base'
	]);
	assert.equal((await calls('commitPlan')).length, 0);
	if (process.env.GOLDEN_REMOVAL_SCREENSHOT)
		await page.screenshot({ path: process.env.GOLDEN_REMOVAL_SCREENSHOT });
	await button('Remove 3 extensions').click();
	await page.getByText('Selected extensions removed.').waitFor();
	assert.deepEqual(await calls('commitPlan'), [
		{ kind: 'commitPlan', plan: { id: 'removal-4', epoch: '5' }, approvals: [], native: [] }
	]);
	assert.deepEqual(errors, []);
	console.log(
		'Installation, update, repair, promotion, disable, cascade and orphan choices passed.'
	);
} finally {
	await browser?.close();
	await server.close();
}
