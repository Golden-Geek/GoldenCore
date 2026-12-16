<script lang="ts">
	import MainWindow from '../../../components/app/MainWindow.svelte';
	import { useApplicationHost } from '../../../host/application-context';

	const host = useApplicationHost();
</script>

<MainWindow
	application={host.application}
	httpBaseUrl={host.endpoints.httpBaseUrl}
	wsUrl={host.endpoints.wsUrl} />
