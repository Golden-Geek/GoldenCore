import { mount } from 'svelte';
import ProjectProviderFixture from './ProjectProviderFixture.svelte';

declare const LEVEL_FIXTURE_BACKEND_PORT: number;
const target = document.getElementById('app');
if (!target) throw new Error('Missing workbench mount.');
mount(ProjectProviderFixture, {
	target,
	props: { developmentBackendPort: LEVEL_FIXTURE_BACKEND_PORT }
});
