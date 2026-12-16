<script lang="ts">
	import ApplicationRoot from '../../../components/app/ApplicationRoot.svelte';
	import ProjectProviderWorkbench from './ProjectProviderWorkbench.svelte';

	const { developmentBackendPort }: { developmentBackendPort: number } = $props();
</script>

<ApplicationRoot
	expectedApplicationId="fixture"
	development
	{developmentBackendPort}>
	<ProjectProviderWorkbench />
</ApplicationRoot>

<style>
	:global(html),
	:global(body),
	:global(#app) {
		width: 100%;
		height: 100%;
		margin: 0;
	}
</style>
