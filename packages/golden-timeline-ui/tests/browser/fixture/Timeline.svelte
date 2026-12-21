<script lang="ts">
	import TimelineRuler from '../../../TimelineRuler.svelte';
	import TimelineTransport from '../../../TimelineTransport.svelte';
	let ripple = $state(false);
	let end = $state(12000);
	let last = $state('');
	const cues = [
		{ id: 'a', time: 4000, label: 'First' },
		{ id: 'b', time: 8000, label: 'Second' }
	];
</script>

<div style="width: 170px">
	<TimelineTransport
		position={0}
		duration={end}
		fps={25}
		playing={false}
		looping={false}
		magnet={false}
		{ripple}
		onripple={(value) => (ripple = value)}
		onseek={() => {}}
		onaction={() => {}} />
</div>
<div style="width: 600px; height: 100px">
	<TimelineRuler
		{cues}
		{ripple}
		view={{ start: 0, end }}
		duration={end}
		fps={25}
		position={0}
		onview={() => {}}
		onseek={() => {}}
		onmovecue={(_, time, __, mode) => (last = 'step ' + time + ' ' + mode)}
		onmovecuegesture={(_, phase, time, __, mode) => {
			if (phase === 'drag' && mode) end = 12000 + time - 4000;
			else end = 12000;
			last = phase + ' ' + time + ' ' + mode;
		}} />
</div>
<output>{last}</output>
