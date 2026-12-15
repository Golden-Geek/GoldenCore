let calls = 0;

export default {
    activate(ctx) {
        ctx.features.bind("original", ({ a }) => ({ rgb: a }));
        ctx.services.bind("lookup-color", async (name, { features, services }) => {
            if (name === "providers") {
                const keys = features.candidates("studio.palette.mix@1").join("/");
                if (keys === "studio.palette:original") return 1;
                if (keys === "studio.blender:blend/studio.palette:original") return 2;
                throw new Error("unexpected palette implementations");
            }
            if (name === "fault") throw new Error("fixture provider stopped");
            if (name === "count") return calls;
            calls += 1;
            if (name !== "recursive") return 0xff8000;
            try {
                return await services.resolve("studio.palette.lookup@1", "color")(name);
            } catch (error) {
                const path = error.details.dependencyChain;
                if (error.code === "cycle" && path.join("/") === "studio.blender/studio.palette/studio.palette") {
                    return 777;
                }
                throw error;
            }
        });
    }
};
