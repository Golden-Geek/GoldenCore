export default {
    activate(ctx) {
        ctx.services.bind('read', exercise);
        ctx.services.bind('write', exercise);
    },
};

let previous;

async function exercise(input, ctx) {
    try {
        if (input.op === 'reuse') {
            await previous.send(new Uint8Array([99]));
            return 'should have expired';
        }
        const device = await ctx.resources.openDevice(input.scope);
        previous = device;
        switch (input.op) {
            case 'send':
                await device.send(new Uint8Array([0, 7, 255]));
                return 'sent';
            case 'large':
                await device.send(new Uint8Array(4097));
                return 'should have hit the limit';
            case 'closed':
                await device.close();
                await device.receive();
                return 'should have closed';
            case 'concurrent': {
                const pending = device.receive().catch(error => error.code);
                const denied = await device.receive().catch(error => error.code);
                await device.close();
                return `${denied}:${await pending}`;
            }
            case 'gap':
                await device.send(new Uint8Array([16]));
                return (await device.receive()).join(',');
            case 'length': {
                const packet = await device.receive();
                return `${packet.length}:${packet[packet.length - 1]}`;
            }
            default:
                return (await device.receive()).join(',');
        }
    } catch (error) {
        return error.code ?? error.name;
    }
}
