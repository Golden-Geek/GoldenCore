import assert from 'node:assert/strict';
import { resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { writeFile } from 'node:fs/promises';
import { build, preview } from 'vite';
import { svelte } from '@sveltejs/vite-plugin-svelte';
import { chromium } from 'playwright-core';
const root = fileURLToPath(new URL('./fixture/', import.meta.url));
const outDir = fileURLToPath(
	new URL('../../../../target/qualification/m1312-numeric', import.meta.url)
);
await build({
	configFile: false,
	root,
	plugins: [svelte({ configFile: false })],
	logLevel: 'warn',
	build: { outDir, emptyOutDir: true, rollupOptions: { input: resolve(root, 'numeric.html') } }
});
const server = await preview({
	configFile: false,
	root,
	build: { outDir },
	logLevel: 'warn',
	preview: { host: '127.0.0.1', port: 0, strictPort: true }
});
let browser;
const errors = [],
	checks = [];
try {
	browser = await chromium.launch({ headless: true });
	const page = await browser.newPage({ viewport: { width: 1000, height: 1100 } });
	page.on('pageerror', (error) => errors.push(error.message));
	await page.goto(`http://127.0.0.1:${server.httpServer.address().port}/numeric.html`);
	await page.waitForFunction(() => Boolean(window.numericFixture));
	await page.evaluate(() => window.numericFixture.connect());
	const state = () => page.evaluate(() => window.numericFixture.inspect());
	const reset = async () => {
		await page.evaluate(() => window.numericFixture.setup());
		await page.waitForTimeout(30);
	};
	const region = (name) => page.locator(`[data-numeric="${name}"]`);
	const waitForUnboundedLock = () =>
		page.waitForFunction(
			() => document.pointerLockElement?.getAttribute('aria-label') === 'Adjust Unbounded'
		);
	const waitForDragEnd = () =>
		page.waitForFunction(
			() => !document.pointerLockElement && !window.numericFixture.inspect().active
		);
	async function drag(name, dx, options = {}) {
		const slider = region(name).getByRole('slider').first();
		const bounds = await slider.boundingBox();
		assert(bounds);
		await page.mouse.move(bounds.x + bounds.width / 2, bounds.y + bounds.height / 2);
		await page.mouse.down();
		await page.mouse.move(bounds.x + bounds.width / 2 + dx, bounds.y + bounds.height / 2, {
			steps: 8
		});
		if (options.cancel) await page.keyboard.press('Escape');
		await page.mouse.up();
		await waitForDragEnd();
	}
	await drag('Milliseconds', 12);
	let result = await state();
	assert.equal(result.values[0].value, 3.25);
	assert.equal(result.records.filter((intent) => intent.kind === 'beginEdit').length, 1);
	assert.equal(result.records.filter((intent) => intent.kind === 'endEdit').length, 1);
	assert.equal(await region('Milliseconds').locator('input').inputValue(), '00:00:00.00325');
	checks.push('relative fractional milliseconds; one grouped gesture');
	await drag('Milliseconds', -100);
	assert.equal((await state()).values[0].value, 0);
	await drag('Milliseconds', 100);
	assert.equal((await state()).values[0].value, 10);
	checks.push('zero and declared upper bound');
	await reset();
	await drag('Unbounded', 12);
	assert.equal((await state()).values[3].value, 6.5);
	await drag('Unbounded', 12, { cancel: true });
	assert.equal((await state()).values[3].value, 6.5);
	checks.push('unbounded stepped drag; Escape restoration');
	await reset();
	const unbounded = region('Unbounded').getByRole('slider');
	const bounds = await unbounded.boundingBox();
	assert(bounds);
	const x = bounds.x + bounds.width / 2;
	const y = bounds.y + bounds.height / 2;
	await unbounded.evaluate((element) => {
		const request = element.requestPointerLock.bind(element);
		element.dataset.lockRequests = '';
		element.requestPointerLock = (options) => {
			element.dataset.lockRequests += options?.unadjustedMovement ? 'raw ' : 'adjusted ';
			if (options?.unadjustedMovement) {
				document.dispatchEvent(new Event('pointerlockerror'));
				return Promise.reject(new DOMException('Raw mouse input unavailable', 'NotSupportedError'));
			}
			return request();
		};
	});
	await page.mouse.move(x, y);
	await page.mouse.down();
	await waitForUnboundedLock();
	assert.equal(await unbounded.getAttribute('data-lock-requests'), 'raw adjusted ');
	assert.equal(await unbounded.evaluate((element) => getComputedStyle(element).cursor), 'none');
	assert.equal((await state()).values[3].value, 3.5);
	await page.mouse.move(x + 4, y);
	assert.equal((await state()).values[3].value, 4.5);
	await page.mouse.move(x + 1500, y, { steps: 5 });
	await page.mouse.up();
	await waitForDragEnd();
	assert.equal((await state()).values[3].value, 378.5);
	assert.notEqual(await unbounded.evaluate((element) => getComputedStyle(element).cursor), 'none');
	await unbounded.evaluate((element) => delete element.requestPointerLock);
	checks.push('raw pointer lock is preferred and adjusted fallback retains the first movement');
	checks.push('locked drag continues beyond the viewport and restores the cursor on release');
	await page.evaluate(() => {
		window.__PLATFORM__ = 'windows';
		window.isTauri = true;
	});
	await reset();
	await unbounded.evaluate((element) => {
		element.dataset.lockRequests = '0';
		element.requestPointerLock = () => {
			element.dataset.lockRequests = '1';
			return Promise.reject(new Error('WebView2 slider should use pointer capture'));
		};
	});
	await page.mouse.move(x, y);
	await page.mouse.down();
	assert.equal(await unbounded.evaluate((element) => getComputedStyle(element).cursor), 'none');
	await page.mouse.move(x + 1500, y, { steps: 5 });
	await page.mouse.up();
	await waitForDragEnd();
	assert.equal((await state()).values[3].value, 378.5);
	assert.notEqual(await unbounded.evaluate((element) => getComputedStyle(element).cursor), 'none');
	await drag('Unbounded', 12, { cancel: true });
	assert.equal((await state()).values[3].value, 378.5);
	assert.notEqual(await unbounded.evaluate((element) => getComputedStyle(element).cursor), 'none');
	assert.equal(await unbounded.getAttribute('data-lock-requests'), '0');
	await unbounded.evaluate((element) => delete element.requestPointerLock);
	await page.evaluate(() => {
		delete window.__PLATFORM__;
		delete window.isTauri;
	});
	checks.push('Windows desktop drag hides the cursor without pointer lock and supports Escape');
	await reset();
	const offGrid = region('Bounded').getByRole('slider');
	const offGridBounds = await offGrid.boundingBox();
	assert(offGridBounds);
	await offGrid.evaluate((element) =>
		element.addEventListener(
			'pointerdown',
			(event) => {
				element.dataset.testPointer = String(event.pointerId);
			},
			{ once: true }
		)
	);
	await page.mouse.move(
		offGridBounds.x + offGridBounds.width / 2,
		offGridBounds.y + offGridBounds.height / 2
	);
	await page.mouse.down();
	await page.waitForFunction(
		() => document.pointerLockElement?.getAttribute('aria-label') === 'Adjust Bounded'
	);
	await offGrid.dispatchEvent('pointermove', {
		pointerId: Number(await offGrid.getAttribute('data-test-pointer')),
		movementX: 0,
		movementY: 0
	});
	assert.equal((await state()).values[2].value, 2.2);
	assert(!(await state()).records.some((intent) => intent.kind === 'setParam'));
	await page.mouse.up();
	await waitForDragEnd();
	checks.push('stationary lock event does not snap an off-grid parameter');
	await reset();
	await page.keyboard.down('Alt');
	await drag('Milliseconds', 20);
	await page.keyboard.up('Alt');
	assert.equal((await state()).values[0].value, 0.75);
	await reset();
	await page.keyboard.down('Shift');
	await drag('Milliseconds', 1);
	await page.keyboard.up('Shift');
	assert.equal((await state()).values[0].value, 2.75);
	checks.push('fine/coarse pointer modifiers retain the declared grid');
	await reset();
	for (const cancellation of ['pointercancel', 'pointerlockchange', 'lostpointercapture']) {
		const target = region('Milliseconds').getByRole('slider');
		if (cancellation === 'lostpointercapture') {
			await target.evaluate((element) => {
				element.requestPointerLock = () => Promise.reject(new Error('Pointer lock denied'));
			});
		}
		await target.evaluate((element) =>
			element.addEventListener(
				'pointerdown',
				(event) => {
					element.dataset.testPointer = String(event.pointerId);
				},
				{ once: true }
			)
		);
		const bounds = await target.boundingBox();
		await page.mouse.move(bounds.x + bounds.width / 2, bounds.y + bounds.height / 2);
		await page.mouse.down();
		await page.mouse.move(bounds.x + bounds.width / 2 + 10, bounds.y + bounds.height / 2);
		const pointerId = Number(await target.getAttribute('data-test-pointer'));
		if (cancellation === 'pointercancel')
			await target.dispatchEvent('pointercancel', { pointerId });
		else if (cancellation === 'pointerlockchange') {
			await page.waitForFunction(() => Boolean(document.pointerLockElement));
			await page.evaluate(() => document.exitPointerLock());
			await waitForDragEnd();
		} else
			await target.evaluate(
				(element, pointerId) => element.releasePointerCapture(pointerId),
				pointerId
			);
		await page.mouse.up();
		await waitForDragEnd();
		assert.equal((await state()).values[0].value, 0.25);
		assert.equal((await state()).active, false);
	}
	checks.push('pointer cancellation, lock loss and capture loss restore the initial value');
	await region('Seconds').getByRole('slider').focus();
	await page.keyboard.press('ArrowRight');
	assert.equal((await state()).values[1].value, 1.2501);
	assert.equal(await region('Seconds').locator('input').inputValue(), '00:00:01.2501');
	await region('Seconds').locator('input').fill('00:00:02.3456');
	await region('Seconds').locator('input').press('Enter');
	assert.equal((await state()).values[1].value, 2.3456);
	checks.push('seconds precision and keyboard/clock entry');
	assert.equal(await region('Free precision').locator('input').inputValue(), '00:00:01.234567');
	await region('Free precision').locator('input').focus();
	await region('Free precision').locator('input').press('Enter');
	assert.equal((await state()).values[8].value, 1.234567);
	await drag('Free precision', 20);
	assert(Math.abs((await state()).values[8].value - 1.254567) < 1e-10);
	checks.push('unstepped fractional time survives focus/blur and relative drag');
	await drag('Bounded', 100);
	const bounded = (await state()).values[2].value;
	assert(bounded > 2 && bounded <= 10 && bounded % 0.5 === 0);
	await region('Bounded').getByRole('slider').press('End');
	assert.equal((await state()).values[2].value, 10);
	await region('Bounded').getByRole('slider').press('Home');
	assert.equal((await state()).values[2].value, 0);
	checks.push('bounded time slider and keyboard endpoints');
	assert(await region('Read only').getByRole('slider').isDisabled());
	assert((await region('Read only').locator('input').getAttribute('readonly')) !== null);
	assert(await region('Disabled').getByRole('slider').isDisabled());
	checks.push('disabled and read-only admission');
	await reset();
	await drag('Integer', 12);
	result = await state();
	assert.equal(result.values[6].value, 12);
	await drag('Vector', 20);
	result = await state();
	assert(result.records.some((intent) => intent.kind === 'setParamComponent'));
	assert.equal(result.records.filter((intent) => intent.kind === 'beginEdit').length, 2);
	checks.push('ordinary integer and zero-start vector regression');
	await reset();
	await drag('Implicit integer step', 1);
	assert.deepEqual((await state()).values[9], { kind: 'int', value: 3 });
	await drag('Implicit integer step', 10);
	assert.equal((await state()).values[9].value, 4);
	await drag('Implicit integer step', -1);
	assert.equal((await state()).values[9].value, 3);
	await drag('Unbounded integer', -1);
	assert.deepEqual((await state()).values[10], { kind: 'int', value: -1 });
	await region('Unbounded integer').getByRole('slider').press('ArrowRight');
	assert.equal((await state()).values[10].value, 0);
	checks.push('one-pixel drags and arrow keys work on integers without a declared step');
	await reset();
	await drag('Dashboard', 20);
	assert((await state()).values[1].value > 1.25);
	checks.push('actual shared Dashboard consumer');
	await page.evaluate(() => window.numericFixture.holdEvents());
	await drag('Seconds', 20);
	result = await state();
	assert(result.pending > 0);
	const draft = await region('Seconds').locator('input').inputValue();
	await page.evaluate(() => window.numericFixture.releaseEvents());
	await page.waitForTimeout(30);
	assert.equal(await region('Seconds').locator('input').inputValue(), draft);
	checks.push('held graph publication retains final local projection');
	await page.mouse.move(bounds.x + bounds.width / 2, bounds.y + bounds.height / 2);
	await page.mouse.down();
	await waitForUnboundedLock();
	await page.evaluate(() => window.numericFixture.unmount());
	await page.mouse.up();
	await waitForDragEnd();
	assert.equal(
		await page
			.locator('html')
			.evaluate((element) => element.classList.contains('slider-hide-cursor')),
		false
	);
	assert.deepEqual(errors, []);
	checks.push('unmount closes the edit and releases pointer lock');
	await writeFile(resolve(outDir, 'result.json'), JSON.stringify({ checks, errors }, null, 2));
	console.log(JSON.stringify({ result: 'pass', checks, errors }));
} catch (error) {
	console.error(
		JSON.stringify({
			errors,
			checks,
			body: await browser?.contexts()[0]?.pages()[0]?.locator('body').innerText()
		})
	);
	throw error;
} finally {
	await browser?.close();
	await server.httpServer.close();
}
