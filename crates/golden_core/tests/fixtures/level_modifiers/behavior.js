export default {
    activate(ctx) {
        ctx.features.bind("plus-one", ({ value }) => ({ value: value + 1 }));
        ctx.features.bind("times-two", ({ value }) => ({ value: value * 2 }));
        ctx.features.bind("subtract-one", ({ value }) => ({ value: value - 1 }));
    }
};
