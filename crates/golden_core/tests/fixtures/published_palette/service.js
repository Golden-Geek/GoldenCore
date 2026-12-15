export default {
    activate(ctx) {
        ctx.services.bind("lookup-color", name => name === "broken" ? -1 : 0xff8000);
    }
};
