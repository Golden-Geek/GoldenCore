export default {
    activate(ctx) {
        ctx.features.bind("blend", ({ a, b, mix }) => ({
            rgb: mix === 0 ? [1, 2, 3] : a.map((channel, index) => channel * (1 - mix) + b[index] * mix)
        }));
    }
};
