import { defineExtension } from "@golden/sdk"

export default defineExtension({
  id: "studio.levels",
  name: "Levels",
  version: "1.0.0",
  requires: [
    { id: "fixture.level.transform", major: 1, minMinor: 0 }
  ],
  permissions: [],
  contributes: [
    { id: "double", contract: "fixture.level.transform", major: 1,
      kind: "provide", handler: "double" }
  ],
  activate(ctx) {
    ctx.features.bind("double", ({ value }) => ({ value: value * 2 }))
  }
})
