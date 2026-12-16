function applyLevel(requestId, target) {
	if (!gc.invokeAppOperation(requestId, 'golden.extension-command', 'invoke', {
		id: 'fixture.core:apply-level',
		target
	})) {
		throw new Error('Level command was not admitted');
	}
}

function onAppOperationResult(reply) {
	gc.emit('fixture-level-reply', reply);
}
