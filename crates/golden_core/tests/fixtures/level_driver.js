function applyLevel(requestId, target) {
	if (!gc.invokeAppOperation(requestId, 'fixture', 'apply-level', { target })) {
		throw new Error('Level command was not admitted');
	}
}

function onAppOperationResult(reply) {
	gc.emit('fixture-level-reply', reply);
}
