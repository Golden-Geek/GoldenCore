let availability;

export default {
    activate(ctx) {
        ctx.features.bind("original", ({ a }) => ({ rgb: a }));
        ctx.services.onAvailability(snapshot => {
            availability = snapshot.find(entry => entry.key === "studio.palette.lookup@1")?.status.kind;
        });
        ctx.services.bind("relay-color", async (name, { services }) => {
            if (name === "availability") return {available: 21, unavailable: 22, permissionDenied: 23}[availability];
            const lookup = services.resolve("studio.palette.lookup@1", "color");
            return lookup === null ? 11 : await lookup(name);
        });
    }
};
