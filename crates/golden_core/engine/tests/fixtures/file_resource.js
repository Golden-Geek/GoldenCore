let retained;

export default {
	activate(ctx) {
		if (ctx.resources) throw new Error('registration exposed resources');
		ctx.services.bind('files', async (input, call) => {
			try {
				if (input.op === 'proxy') {
					call.services.resolve('studio.files.access@1', 'apply');
				} else if (input.op === 'capacity') {
					for (let index = 0; index < 5; index++) {
						await call.resources.openFile('media', input.path, 'read');
					}
				} else if (input.op === 'reuse') {
					await retained.close();
				} else if (input.op === 'read') {
					const file = await call.resources.openFile('media', input.path, 'read');
					const result = await file.read(4);
					await file.close();
					return String(result[0]);
				} else {
					const file = await call.resources.openFile('media', input.path, 'write');
					await file.write(new Uint8Array([0, 249, 128, 13, 10]));
					await file.write(new Uint8Array([42]));
					if (input.op === 'commit') await file.close();
					if (input.op === 'discard') await file.discard();
					if (input.op === 'retain') retained = file;
				}
				return 'ok';
			} catch (error) {
				return error.code;
			}
		});
	}
};
