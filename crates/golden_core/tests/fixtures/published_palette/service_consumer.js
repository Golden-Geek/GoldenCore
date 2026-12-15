let lookup;

export default {
    activate(ctx) {
        ctx.features.bind("blend", ({ a, b, mix }) => ({
            rgb: a.map((channel, index) => channel * (1 - mix) + b[index] * mix)
        }));
        ctx.services.bind("relay-color", async (name, { services }) => {
            lookup ??= services.resolve("studio.palette.lookup@1", "color");
            return await lookup(name);
        });
    }
};
