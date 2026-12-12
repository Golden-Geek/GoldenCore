import { mount } from 'svelte';
import MainWindow from '../../../../components/app/MainWindow.svelte';
import { extensionPanelRequest } from '../../../../extensions/panel';
import type { UiDiscoveryDto } from '../../../../generated/rust_protocol/UiDiscoveryDto';
import { captureProjectUiState, restoreProjectUiState } from '../../../../store/project-ui-state';
import { appState } from '../../../../store/workbench.svelte';

const rootElement = document.querySelector<HTMLElement>('#app')!;
rootElement.style.cssText = 'position:fixed;inset:0';
const discovery: UiDiscoveryDto = await (await fetch('/.well-known/golden-ui')).json();
mount(MainWindow, {
	target: rootElement,
	props: {
		application: discovery.application,
		httpBaseUrl: `${location.origin}/api/ui`,
		wsUrl: `ws://${location.host}/api/ui/ws`,
		initialPanels: [{ panelType: 'outliner', panelId: 'outliner' }]
	}
});
const session = appState.session!;

const fixture = {
	get ready() {
		return session.status === 'connected';
	},
	get generation() {
		return session.projectGeneration;
	},
	get selectedPath() {
		return session.getFirstSelectedNode()?.decl_id;
	},
	get counter() {
		const nodes = session.graph.state.nodesById;
		const node = [...nodes.values()].find(
			(node) => node.extension?.type_id === 'golden.fixture:counter'
		);
		if (!node) return null;
		const read = (path: string) => {
			const field = [...nodes.values()].find((node) => node.decl_id === path);
			return field?.data.kind === 'parameter' && field.data.param.value.kind === 'int'
				? field.data.param.value.value
				: null;
		};
		return {
			uuid: node.uuid,
			available: node.extension?.available,
			count: read('settings/count'),
			step: read('settings/step')
		};
	},
	async addCounter() {
		const root = session.graph.state.rootId;
		const candidate = session.getNodeData(root!)?.creatable_user_items[0];
		if (!candidate) throw new Error('The Counter catalog entry is unavailable');
		await session.sendIntent({
			kind: 'createUserItem',
			parent: root!,
			node_type: candidate.node_type
		});
	},
	selectCounter() {
		const counter = [...session.graph.state.nodesById.values()].find(
			(node) => node.extension?.available
		);
		if (!counter) return null;
		session.selectNode(counter.node_id);
		return counter.uuid;
	},
	openBoundPanel() {
		const counter = this.selectCounter();
		if (!counter) throw new Error('No Counter is available');
		appState.panels?.showPanel(extensionPanelRequest('golden.fixture:editor', counter));
		session.clearSelection();
	},
	get count() {
		return [...session.graph.state.nodesById.values()].find(
			(node) => node.decl_id === 'settings/count' && node.data.kind === 'parameter'
		)?.data;
	},
	recordPoint(uuid: string) {
		const row = session.graph.state.nodesById.getByUuid(uuid);
		const child = (children: number[] | undefined, declaration: string) =>
			children?.map((id) => session.getNodeData(id)).find((node) => node?.decl_id === declaration);
		const samples = child(row?.children, 'samples');
		const sample = samples?.children[0] == null ? null : session.getNodeData(samples.children[0]);
		const point = child(sample?.children, 'point');
		return point?.data.kind === 'parameter' ? point.data.param.value : null;
	},
	undo: () => session.undo(),
	redo: () => session.redo(),
	newProject: () => session.client.projectNew(),
	save: (path: string) =>
		session.runEditBarrier(() =>
			session.client.projectSave(path, captureProjectUiState(session.selectedNodesIds))
		),
	open: (path: string) =>
		session.runProjectGraphTransition(async (control) => {
			const project = await session.client.projectLoad(path);
			control.markRuntimeGraphReplaced();
			if (!(await session.refreshSnapshotAfterCurrentSynchronization()))
				throw new Error('Cannot refresh the reopened fixture');
			restoreProjectUiState(project.ui_state);
		})
};

Object.assign(window, { extensionWorkbenchFixture: fixture });
