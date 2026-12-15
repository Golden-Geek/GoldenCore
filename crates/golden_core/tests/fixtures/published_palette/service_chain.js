export default {
    activate(ctx) {
        ctx.services.bind("lookup-color", async (name, { services }) => {
            if (next === null) return 9;
            try {
                return await services.resolve(next, "color")(name);
            } catch (error) {
                if (error.code === "cycle" && error.details.dependencyChain.length === 10) return 7;
                throw error;
            }
        });
    }
};
