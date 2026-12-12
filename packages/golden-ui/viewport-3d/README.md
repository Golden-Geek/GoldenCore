# 3D viewport helpers

Import the shared camera and gizmo functions from `golden_ui/viewport-3d`. A view uses
logical pixel dimensions and +X right, +Y up, and +Z forward. Keep one view for projection
and pointer picking. Store the pointer-down view for drag calculations.

`camera` builds an orbit view with a vertical field of view in degrees. Use `orbitByPixels`,
`panByPixels`, and `wheelZoom` for navigation, and `frame` or `frameAll` to fit world bounds.
`axisDrag`, `planeDrag`, and `ringDrag` return deltas from a known anchor. Editors apply
those deltas to their own typed authoring model and gesture history.

`projectionRows` gives four float4 values for a raster program. The xyz fields are the eye,
right, up, and forward. The fourth fields give the perspective slope, orthographic offset,
viewport width, and viewport height in that order. After subtracting the eye, the clip-space W
is the forward depth times slope plus offset. Scale the right coordinate by height over width.
The renderer or caller chooses a depth mapping. Keep the viewport, origin and near plane
consistent when drawing overlays.

The Video runtime fixture uses these rows for two instanced views. The UI tests verify
that editor projection lands on their GPU sample positions. See
[the instanced WGSL fixture](../../../crates/golden_video/tests/fixtures/instanced_procedure.wgsl)
and [the reference poses](../../../crates/golden_video/tests/fixtures/viewport_3d.json).
