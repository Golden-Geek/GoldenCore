import { connectExtensionPanel } from 'golden_ui/extensions/panel';

const golden = connectExtensionPanel();
const count = document.querySelector<HTMLInputElement>('#count')!;
const apply = document.querySelector('button')!;
const status = document.querySelector('output')!;
let counter: string | null = null;

golden.observeTarget((target) => {
	const parameter = target?.parameters.find((field) => field.path === 'count');
	if (parameter?.value.kind === 'int') {
		count.value = String(parameter.value.value);
		count.disabled = apply.disabled = parameter.readOnly;
		counter = target!.uuid;
		status.value = '';
	} else {
		counter = null;
		count.value = '';
		count.disabled = apply.disabled = true;
		status.value = 'Select a Counter node to edit it.';
	}
});

apply.addEventListener('click', async () => {
	if (!counter || !Number.isSafeInteger(count.valueAsNumber)) return;
	try {
		await golden.edit(
			counter,
			[{ path: 'count', value: { kind: 'int', value: count.valueAsNumber } }],
			'Set Count'
		);
		status.value = '';
	} catch (error) {
		status.value = error instanceof Error ? error.message : String(error);
	}
});
