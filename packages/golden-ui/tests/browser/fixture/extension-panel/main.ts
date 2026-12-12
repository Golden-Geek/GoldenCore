import { connectExtensionPanel, type ExtensionPanelTarget } from '../../../../extensions/panel';

const golden = connectExtensionPanel();
const count = document.querySelector<HTMLOutputElement>('#count')!;
const step = document.querySelector<HTMLOutputElement>('#step')!;
const result = document.querySelector<HTMLOutputElement>('#result')!;
let target: ExtensionPanelTarget | null = null;
golden.observeVisibility((visible) => {
	document.body.dataset.visible = String(visible);
});
golden.observeTarget((active) => {
	target = active;
	const value = active?.parameters.find((parameter) => parameter.path === 'settings/count')?.value;
	count.textContent = value?.kind === 'int' ? String(value.value) : 'No Counter selected';
	const increment = active?.parameters.find(
		(parameter) => parameter.path === 'settings/step'
	)?.value;
	step.textContent = increment?.kind === 'int' ? String(increment.value) : '';
});

function bind(id: string, action: () => Promise<unknown>) {
	document.querySelector(`#${id}`)!.addEventListener('click', () => {
		void action().then(
			(value) => {
				result.textContent = value === undefined ? 'Applied' : JSON.stringify(value);
			},
			(error: unknown) => {
				result.textContent = String(error);
			}
		);
	});
}
bind('edit', () =>
	golden.edit(
		target!.uuid,
		[
			{ path: 'settings/count', value: { kind: 'int', value: 7 } },
			{ path: 'settings/step', value: { kind: 'int', value: 3 } }
		],
		'Set Counter'
	)
);
bind('select', () => golden.select(target!.uuid, 'settings/count'));
bind('echo', () => golden.invoke('golden.fixture:echo', { answer: 42 }));
bind('spin', () => golden.invoke('golden.fixture:spin', null));
bind('forbidden', () => golden.invoke('golden.fixture:invalid_json', null));

bind('append', () =>
	golden.appendRecord(target!.uuid, 'history/batches', {
		values: { amount: { kind: 'int', value: 7 } },
		collections: {
			samples: [{ values: { point: { kind: 'vec3', value: [0.25, 0.5, 0.75] } } }]
		}
	})
);
