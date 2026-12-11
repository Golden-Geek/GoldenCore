import assert from 'node:assert/strict';
import { fileURLToPath } from 'node:url';
import { build, preview } from 'vite';
import { chromium } from 'playwright-core';
import { checkCurveInput } from './input.mjs';
import { checkCurvePermissions } from './permissions.mjs';
import { checkCurvePaint } from './paint.mjs';
import { checkCurveOperations, checkCurveDisposal } from './operations.mjs';
import { checkCurveResize } from './resize.mjs';
import { checkGradient } from './gradient.mjs';
const configFile = fileURLToPath(new URL('./vite.config.ts', import.meta.url));
await build({ configFile, logLevel: 'warn' });
const server = await preview({ configFile, logLevel: 'warn' });
let browser;
try {
	browser = await chromium.launch({ channel: 'msedge', headless: true });
	const page = await browser.newPage({ viewport: { width: 1280, height: 960 } });
	page.setDefaultTimeout(5000);
	const errors = [];
	page.on('pageerror', (error) => {
		errors.push(error.message);
		console.error(error.message);
	});
	await page.goto(`http://127.0.0.1:${server.httpServer.address().port}`);
	const primary = page.getByLabel('Primary curve Inspector', { exact: true });
	const canvas = primary.locator('canvas.curve-canvas');
	const selected = page.getByLabel('Selected curve nodes');
	const plot = primary.locator('.curve-canvas-shell');
	const plotHeight = () => plot.evaluate((element) => element.clientHeight);
	await canvas.waitFor();
	const defaults = await page.evaluate(() => {
		const rem = parseFloat(getComputedStyle(document.documentElement).fontSize);
		return {
			standalone: Math.round(Math.min(32 * rem, innerHeight * 0.5)),
			nested: Math.round(Math.min(11 * rem, innerHeight * 0.24))
		};
	});
	assert.equal(await plotHeight(), defaults.standalone, 'root Inspector opens a taller curve');
	await page.getByRole('button', { name: 'Select Curve container', exact: true }).click();
	await primary.locator('[data-node-id="1"] > .node-header .node-title').press('Enter');
	await canvas.waitFor();
	assert.equal(await plotHeight(), defaults.nested, 'nested Inspector opens a compact curve');
	await canvas.scrollIntoViewIfNeeded();
	await page.waitForFunction(() => {
		const bounds = document.querySelector('.curve-bounds-readout')?.textContent;
		return bounds && !bounds.includes('min: -,');
	});
	const nested = await canvas.boundingBox();
	const position = { x: nested.width * 0.7, y: nested.height * 0.55 };
	await canvas.click({ position, trial: true });
	const visible = await canvas.boundingBox();
	const title = primary.locator('.inspector-header .title-text');
	const expectContainer = async () => {
		assert.equal(await selected.textContent(), 'Curve container');
		assert.equal(await title.textContent(), 'Curve container');
	};
	const x = visible.x + position.x;
	const y = visible.y + position.y;
	await page.mouse.move(x, y);
	await page.mouse.down();
	await expectContainer();
	await page.mouse.up();
	await expectContainer();
	await page.mouse.move(x + 25, y);
	await page.mouse.down();
	await page.mouse.move(x + 50, y + 15, { steps: 3 });
	await page.mouse.up();
	await expectContainer();
	const nestedCanvas = await canvas.elementHandle();
	const size = await canvas.boundingBox();
	const edits = page.getByLabel('Curve edits');
	const priorEdits = await edits.textContent();
	await canvas.click({ position: { x: size.width * 0.5, y: size.height * 0.5 } });
	await primary.locator('.selected-curve-node-inspector').waitFor();
	await expectContainer();
	assert.equal(
		await edits.textContent(),
		priorEdits,
		'segment selection does not open a history group'
	);
	await page.waitForFunction(() => {
		const element = document.querySelector('canvas.curve-canvas');
		const pixels = element.getContext('2d').getImageData(0, 0, element.width, element.height).data;
		return pixels.some((channel, i) => i % 4 === 0 && channel === 253 && pixels[i + 2] === 253);
	});
	const handle = await canvas.evaluate((element) => {
		const box = element.getBoundingClientRect();
		const pixels = element.getContext('2d').getImageData(0, 0, element.width, element.height).data;
		let x = 0,
			y = 0,
			count = 0;
		for (let i = 0; i < pixels.length; i += 4) {
			if (pixels[i] === 253 && pixels[i + 1] === 0 && pixels[i + 2] === 253) {
				x += (i / 4) % element.width;
				y += Math.floor(i / 4 / element.width);
				count++;
			}
		}
		return {
			x: (x * box.width) / (count * element.width),
			y: (y * box.height) / (count * element.height)
		};
	});
	await canvas.click({ position: handle, trial: true });
	const handleBox = await canvas.boundingBox();
	const beforeHandle = Number(await page.getByLabel('Curve writes').textContent());
	await page.mouse.move(handleBox.x + handle.x, handleBox.y + handle.y);
	await page.mouse.down();
	await expectContainer();
	await page.mouse.move(handleBox.x + handle.x + 22, handleBox.y + handle.y - 17, { steps: 4 });
	await page.waitForFunction(
		(before) => Number(document.querySelector('[aria-label="Curve writes"]').textContent) > before,
		beforeHandle
	);
	await page.mouse.up();
	await expectContainer();
	assert(await canvas.evaluate((element, old) => element === old, nestedCanvas));
	await canvas.press('Escape');
	await primary.locator('.selected-curve-node-inspector').waitFor({ state: 'detached' });
	await expectContainer();
	await checkCurveResize(page, primary, canvas, selected);
	await page.getByRole('button', { name: 'Replace Curve snapshot', exact: true }).click();
	const initialWrites = await page.getByLabel('Curve writes').textContent();
	await page.getByRole('button', { name: 'Select Curve A', exact: true }).click();
	await canvas.waitFor();
	assert.equal(await plotHeight(), defaults.standalone, 'a nested resize does not affect the root');
	await page.evaluate(() => document.fonts.ready);
	const original = await canvas.elementHandle();
	assert(original);
	const paintEvidence = await checkCurvePaint(page, canvas, selected);
	await page.getByRole('button', { name: 'Run curve guard checks', exact: true }).click();
	assert.equal(await page.getByLabel('Curve guard checks').textContent(), 'pass');
	await page.getByRole('button', { name: 'Select Curve A key 0', exact: true }).click();
	assert.equal(await selected.textContent(), 'Curve A key 0');
	assert(
		await canvas.evaluate((current, old) => current === old, original),
		'key selection keeps the editor mounted'
	);
	assert.equal(await primary.locator('.selected-key-node-inspector').count(), 1);
	const beforeField = await canvas.boundingBox();
	await page.getByRole('button', { name: 'Select key value', exact: true }).click();
	assert.equal(
		await selected.textContent(),
		'Value',
		'field selection stays on the real Parameter'
	);
	assert(await canvas.evaluate((current, old) => current === old, original));
	assert.equal(await primary.locator('.watcher-wrapper').count(), 1);
	assert.deepEqual(await canvas.boundingBox(), beforeField, 'field Watcher cannot move the canvas');
	await page.getByRole('button', { name: 'Select both keys', exact: true }).click();
	assert.equal(await primary.locator('.watcher-wrapper').count(), 0);
	assert.equal(await selected.textContent(), 'Curve A key 0|Curve A key 1');
	assert(await canvas.evaluate((current, old) => current === old, original));
	await page.getByRole('button', { name: 'Select Curve A', exact: true }).click();
	await page.waitForFunction(() => {
		const element = document.querySelector('canvas'),
			context = element?.getContext('2d');
		if (!element || !context || element.width < 100) return false;
		const pixels = context.getImageData(0, 0, element.width, element.height).data;
		let left = Infinity,
			right = -Infinity;
		for (let i = 0; i < pixels.length; i += 4)
			if (pixels[i] === 177 && pixels[i + 1] === 186 && pixels[i + 2] === 201) {
				const x = (i / 4) % element.width;
				left = Math.min(left, x);
				right = Math.max(right, x);
			}
		return right - left > element.width * 0.25;
	});
	const points = await canvas.evaluate((element) => {
		const pixels = element.getContext('2d').getImageData(0, 0, element.width, element.height).data;
		const dots = [];
		for (let i = 0; i < pixels.length; i += 4)
			if (pixels[i] === 177 && pixels[i + 1] === 186 && pixels[i + 2] === 201)
				dots.push({ x: (i / 4) % element.width, y: Math.floor(i / 4 / element.width) });
		const left = Math.min(...dots.map((point) => point.x)),
			right = Math.max(...dots.map((point) => point.x));
		const box = element.getBoundingClientRect();
		return [left, right].map((x) => {
			const group = dots.filter((point) => Math.abs(point.x - x) < 6);
			return {
				x:
					box.x +
					((group.reduce((sum, point) => sum + point.x, 0) / group.length) * box.width) /
						element.width,
				y:
					box.y +
					((group.reduce((sum, point) => sum + point.y, 0) / group.length) * box.height) /
						element.height
			};
		});
	});
	await canvas.evaluate((element) =>
		element.addEventListener(
			'pointerdown',
			(event) => {
				element.dataset.testPointerId = String(event.pointerId);
			},
			{ once: true, capture: true }
		)
	);
	await page.mouse.move(points[0].x, points[0].y);
	await page.mouse.down();
	assert.equal(
		await selected.textContent(),
		'Curve A key 0',
		'canvas pointer-down updates workbench before release'
	);
	assert(await canvas.evaluate((current, old) => current === old, original));
	assert(
		await canvas.evaluate((element) =>
			element.hasPointerCapture(Number(element.dataset.testPointerId))
		),
		'selection keeps owned capture'
	);
	await page.mouse.up();
	await page.getByRole('button', { name: 'Select key value', exact: true }).click();
	assert.equal(await selected.textContent(), 'Value');
	await page.mouse.move(points[0].x, points[0].y);
	await page.mouse.down();
	assert.equal(
		await selected.textContent(),
		'Curve A key 0',
		'pressing an already projected key selects its exact node before release'
	);
	assert(await canvas.evaluate((current, old) => current === old, original));
	assert.equal(await page.getByLabel('Curve writes').textContent(), initialWrites);
	await page.mouse.up();
	await page.keyboard.down('Shift');
	await page.mouse.move(points[1].x, points[1].y);
	await page.mouse.down();
	assert.equal(await selected.textContent(), 'Curve A key 1|Curve A key 0');
	await page.mouse.up();
	await page.keyboard.up('Shift');
	assert.equal(
		await page.getByLabel('Curve writes').textContent(),
		initialWrites,
		'selection does not mutate Parameters'
	);
	await checkCurvePermissions(page, canvas, selected, points);
	await checkCurveInput(page, canvas, selected, points);
	await checkCurveOperations(page, canvas);
	await page.getByRole('button', { name: 'Open locked editors', exact: true }).click();
	await page.getByRole('button', { name: 'Select Curve B key 0', exact: true }).click();
	assert.equal(await primary.locator('canvas.curve-canvas').count(), 1);
	assert.equal(
		await page.getByLabel('Other curve Inspector').locator('canvas.curve-canvas').count(),
		1
	);
	assert(await canvas.evaluate((current, old) => current === old, original));
	assert.equal(
		await selected.textContent(),
		'Curve B key 0',
		'another editor cannot steal external selection'
	);
	await page.getByLabel('Other curve Inspector').locator('canvas.curve-canvas').focus();
	await page.keyboard.press('Escape');
	assert.equal(
		await selected.textContent(),
		'Curve B',
		'locked comparison Escape resolves its own owner'
	);
	await canvas.focus();
	await page.keyboard.press('Escape');
	assert.equal(await selected.textContent(), 'Curve A', 'primary Escape has independent ownership');
	await checkCurveDisposal(page, canvas);
	await checkGradient(page, `http://127.0.0.1:${server.httpServer.address().port}`);
	assert.deepEqual(errors, []);
	console.log(
		JSON.stringify({
			result: 'pass',
			paintEvidence,
			scope:
				'Curve operations, typed access/offscreen Inspector, shared selection, capture/cancel and locked owners; Gradient shared stop/field/owner selection, captured cancel versus normal release, permissions, document/disposal and independent locked editors; backend/native qualification remains open'
		})
	);
} finally {
	await browser?.close();
	await new Promise((resolve) => server.httpServer.close(resolve));
}
