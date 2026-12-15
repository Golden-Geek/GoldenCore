export default {activate(ctx){ctx.features.bind("double",({value})=>({value:value*2}))}}
