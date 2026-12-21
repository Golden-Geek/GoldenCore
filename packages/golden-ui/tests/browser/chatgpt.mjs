import assert from 'node:assert/strict';
import { resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { build, preview } from 'vite';
import { svelte } from '@sveltejs/vite-plugin-svelte';
import { chromium } from 'playwright-core';

const root = fileURLToPath(new URL('./fixture/', import.meta.url));
const outDir = fileURLToPath(
	new URL('../../../../target/qualification/accounts/', import.meta.url)
);
const config = { root, configFile: false, logLevel: 'warn' };
await build({
	...config,
	plugins: [svelte({ configFile: false })],
	build: { outDir, emptyOutDir: true, rolldownOptions: { input: resolve(root, 'chatgpt.html') } }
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
	const page = await browser.newPage();
	page.setDefaultTimeout(5000);
	const errors = [];
	page.on('pageerror', (error) => errors.push(error.message));
	await page.goto('http://127.0.0.1:' + server.httpServer.address().port + '/chatgpt.html');
	const button = (name) => page.getByRole('button', { name, exact: true });
	const signIn = button('Continue with ChatGPT');
	await signIn.click();
	await button('Cancel sign-in').click();
	await signIn.click();
	const welcome = page.getByRole('dialog', { name: 'ChatGPT connected' });
	await welcome.waitFor();
	await welcome.getByRole('button', { name: 'Continue', exact: true }).click();
	await button('Manage usage').click();
	const account = page.getByRole('combobox', { name: 'Account' });
	const model = page.getByRole('combobox', { name: 'Model' });
	await model.selectOption('one-model');
	assert.equal(await page.locator('output').innerText(), 'one-model');
	await signIn.click();
	await model.selectOption('two-model');
	assert.equal(await welcome.count(), 0);
	assert.equal(await account.inputValue(), 'two');
	assert.equal(await model.locator('option[value="one-model"]').count(), 0);
	await account.selectOption('one');
	await model.selectOption('one-model');
	await button('Sign out').click();
	await model.waitFor({ state: 'detached' });
	await account.selectOption('one');
	await model.selectOption('one-model');
	await button('Refresh').click();
	await button('Reconnect').click();
	await model.selectOption('one-model');
	const calls = await page.evaluate(() => window.calls);
	assert.deepEqual(
		calls.map((c) => c.action),
		[
			'status',
			'signIn',
			'cancel',
			'signIn',
			'models',
			'usage',
			'signIn',
			'models',
			'select',
			'models',
			'signOut',
			'signIn',
			'models',
			'models',
			'signIn',
			'models'
		]
	);
	assert.equal(calls.at(-2).account, 'one');
	assert.deepEqual(errors, []);
	console.log('ChatGPT preferences passed with simulated account replies.');
} finally {
	await browser?.close();
	await server.close();
}
