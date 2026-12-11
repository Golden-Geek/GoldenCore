import assert from 'node:assert/strict';

export async function checkCurveResize(page, inspector, canvas, selected) {
	const grip = inspector.getByRole('slider', { name: 'Resize curve editor', exact: true });
	const edits = page.getByLabel('Curve edits');
	const beforeEdits = await edits.textContent();
	const beforeSelection = await selected.textContent();
	await grip.scrollIntoViewIfNeeded();
	const element = await canvas.elementHandle();
	assert(element);
	const before = await canvas.boundingBox();
	const gripBox = await grip.boundingBox();
	assert(before && gripBox);
	const x = gripBox.x + gripBox.width / 2;
	const y = gripBox.y + gripBox.height / 2;

	async function expectCanvasHeight(height) {
		await page.waitForFunction(
			({ element, height }) => {
				const box = element.getBoundingClientRect();
				return (
					Math.abs(box.height - height) < 1 &&
					element.height === Math.round(box.height * devicePixelRatio)
				);
			},
			{ element, height }
		);
		assert.equal((await canvas.boundingBox()).width, before.width);
	}

	await page.mouse.move(x, y);
	await page.mouse.down();
	await page.mouse.move(x, y + 64, { steps: 4 });
	await expectCanvasHeight(before.height + 64);
	await page.mouse.move(x, y - 32, { steps: 4 });
	await page.mouse.up();
	await expectCanvasHeight(before.height - 32);

	await grip.press('ArrowUp');
	await expectCanvasHeight(before.height - 16);
	await grip.press('ArrowDown');
	await expectCanvasHeight(before.height - 32);
	await grip.press('Home');
	const min = await grip.getAttribute('aria-valuemin');
	await grip.and(inspector.locator(`[aria-valuenow="${min}"]`)).waitFor();
	await grip.press('End');
	const max = await grip.getAttribute('aria-valuemax');
	await grip.and(inspector.locator(`[aria-valuenow="${max}"]`)).waitFor();
	assert.equal(await selected.textContent(), beforeSelection);
	assert.equal(await edits.textContent(), beforeEdits);
}
