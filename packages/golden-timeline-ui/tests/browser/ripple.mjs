import assert from 'node:assert/strict';
import { fileURLToPath } from 'node:url';
import { build, preview } from 'vite';
import { svelte } from '@sveltejs/vite-plugin-svelte';
import { chromium } from 'playwright-core';

const config = {
	root: fileURLToPath(new URL('./fixture/', import.meta.url)),
	configFile: false,
	logLevel: 'warn',
	build: {
		outDir: fileURLToPath(new URL('../../../../target/qualification/ripple/', import.meta.url)),
		emptyOutDir: true
	}
};
await build({ ...config, plugins: [svelte({ configFile: false })] });
const server = await preview({ ...config, preview: { host: '127.0.0.1', port: 0 } });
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
	await page.goto('http://127.0.0.1:' + server.httpServer.address().port);
	const ripple = page.getByRole('button', { name: 'Ripple cues' });
	const first = page.getByRole('button', { name: 'First' });
	const output = page.locator('output');
	const drag = async (invert) => {
		const { x, y } = await first.boundingBox();
		await page.mouse.move(x + 5, y + 5);
		if (invert) await page.keyboard.down('Alt');
		await page.mouse.down();
		if (invert) await page.keyboard.up('Alt');
		await page.mouse.move(x + 255, y + 5, { steps: 5 });
		await page.mouse.up();
		return output.innerText();
	};
	assert.equal(await ripple.getAttribute('aria-pressed'), 'false');
	assert.equal(await drag(false), 'commit 7960 false');
	assert.equal(await drag(true), 'commit 9000 true');
	await ripple.click();
	assert.equal(await ripple.getAttribute('aria-pressed'), 'true');
	assert.equal(await drag(false), 'commit 9000 true');
	assert.equal(await drag(true), 'commit 7960 false');
	await first.press('ArrowRight');
	assert.equal(await output.innerText(), 'step 4040 true');
	assert.equal(await ripple.getAttribute('aria-pressed'), 'true');
	assert.deepEqual(errors, []);
	console.log('Cue gestures passed with variable duration, Alt inversion and keyboard stepping.');
} finally {
	await browser?.close();
	await server.close();
}
