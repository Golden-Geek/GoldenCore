export default {
    activate(ctx) {
        ctx.features.bind("original", ({ a }) => ({ rgb: a }));
    }
};
