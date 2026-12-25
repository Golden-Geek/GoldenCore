# Depth-tested triangle programs

A host that calls `register_video_extensions` publishes `golden.video.triangles@1`.
Request the `gpu` permission with scope `triangles`. The user approves each archive.
Include the JSON program and WGSL module in that archive.

```json
{
  "requires": [{"id":"golden.video.triangles","major":1}],
  "permissions": [{"kind":"gpu","scope":"triangles","required":true}],
  "contributes": [{
    "id":"program", "contract":"golden.video.triangles", "major":1,
    "kind":"contribute", "execution":"video",
    "permissions":[{"kind":"gpu","scope":"triangles"}],
    "data":{"program":"draw.json"}
  }]
}
```

The [generated declaration](../../packages/golden-video-ui/generated/TriangleProgram.ts)
describes the program. Here is `draw.json` for the [two planes shader](tests/fixtures/triangles/planes.wgsl).

```json
{"shader":"main.wgsl","capacity":2,"stride":16,"vertices":3,"parameters":1,"inputs":0}
```

| Field | Limit |
| --- | --- |
| capacity | 1–1,048,576 instances. The host chooses the active count up to this limit. |
| stride | 4–256 bytes in multiples of four. The pool is at most 64 MiB. |
| vertices | 3–1536 per instance in multiples of three. The entire draw is limited to 12,582,912 vertices. |
| parameters | 0–256 vec4f values after the two host registers. The pool and uniform buffer together must fit the host's per-program budget. |
| inputs | 0–16 consecutive compute texture slots. Defaults to zero. |
| resolve | Optional Boolean. When true, the raster shader declares one `texture_2d<f32>` at binding 19. Requires triangle contract minor 1. |
| rasterInputs | 0–15 consecutive raster image slots beginning at binding 20. Defaults to zero. Requires triangle contract minor 2. |

Use group 0. Binding 0 is an array of `2 + parameters` vec4f uniforms. Register 0
contains width, height, step seconds and the reset flag. Register 1 contains active
count, show seconds, elapsed simulation seconds and raster phase. Bind the pool
as a runtime-sized storage array at binding 1 for compute read/write and binding 2
for vertex and fragment reads. Their element strides must agree. Each optional
`texture_2d<f32>` input uses a consecutive binding starting at 3. The
[tile shader](tests/fixtures/triangles/tiles.wgsl) reads a texture and uses a
32-byte record to draw two triangles per instance.

Write loop-free WGSL. The optional `setup` compute entry uses a single thread.
Use `@workgroup_size(64)` for `advance` and return early for lanes beyond the
active count. Initialize every field the draw reads. The `vertex` entry accepts
vertex and instance indices and returns a clip position with depth in [0, 1]
after perspective division. The `pixel` entry returns one linear premultiplied
`@location(0) vec4f`. Each view clears its own depth and keeps the nearest
fragment. The shader chooses the output values for each view.

Resolve `PreparedContribution<PreparedTriangleProgram>` through the host registry.
Call `bind` with that lease's identity and guard, the active count, finite uniforms
and the declared texture IDs. Schedule the result once as `RenderOperation::Procedure`
at the host extent. Publish each `view` as a `RenderOperation::ProcedureRaster`
using that owner texture ID. A view can replace up to 16 leading parameter
registers to select a camera or output. The raster stage receives the view's
actual extent. Submit through the video runtime to retain the package guard
through installation and device recovery. Revocation stops dispatch and drawing
on subsequent frames.

For a program with `rasterInputs`, request `"minMinor": 2` in the package manifest.
Declare one `texture_2d<f32>` in group 0 per input, at consecutive bindings
starting at 20. Use `view_with_inputs` with that number of texture IDs. Each ID
must identify an available linear premultiplied RGBA image in the render plan.
Images keep their own extents and can be queried with `textureDimensions`.

A host can call `PreparedTriangleProgram::resolve` with that same owner and an
earlier raster target drawn from it at the same extent. The shader receives the target at binding
19 and `frame[1].w = -3`. In this phase the vertex entry emits a fullscreen
triangle from vertex IDs 0 through 2 and the pixel entry returns the final
premultiplied color. The host selects the pass and owns the intermediate texture.
Use `resolve_with_inputs` with the same image IDs in the same order when the
program declares raster inputs.

The [qualification test](src/runtime/core/tests/triangles.rs) checks synchronized
readbacks, depth, direct image inputs and fullscreen resolve across four independent
packages. On Windows, after software tests pass, use the following command from
the Golden workspace.

```text
cargo test-fast --locked -p golden_video --features extensions,d3d11,wgpu-backend --lib triangles:: -- --include-ignored --test-threads=1
```
