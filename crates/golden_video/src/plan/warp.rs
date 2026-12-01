//! Bounded tessellation of a smooth unit-square map followed by a homography.

use super::{MappingError, Point, ProjectiveMapping};
use crate::Extent2D;
use std::sync::Arc;

const MAX_SEGMENTS: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(C)]
/// A point on a perspective-correct textured mesh.
pub struct WarpVertex {
    /// Full-output normalized homogeneous position, with a strictly positive W.
    pub position: [f32; 3],
    /// Cropped-Surface coordinates prior to source crop scaling.
    pub uv: [f32; 2],
}

impl WarpVertex {
    /// GPU vertex components, projected into the tile's homogeneous clip space.
    pub fn in_clip_space(self, viewport: super::UnitRect) -> [f32; 5] {
        let [x, y, w] = self.position;
        [
            2.0 * ((x - viewport.x * w) / viewport.width) - w,
            w - 2.0 * ((y - viewport.y * w) / viewport.height),
            w,
            self.uv[0],
            self.uv[1],
        ]
    }
}

#[derive(Clone, Debug, PartialEq)]
/// A checked triangle list approximating a curved Surface transform.
pub struct WarpMesh {
    vertices: Arc<[WarpVertex]>,
}

impl WarpMesh {
    /// Refine uniformly so every shared edge has the same vertices. Grid knots can
    /// be included by choosing the initial subdivision counts.
    pub fn tessellate(
        perspective: &ProjectiveMapping,
        extent: Extent2D,
        subdivisions: [u8; 2],
        deform: impl Fn(f64, f64) -> [f64; 2],
    ) -> Result<Self, MappingError> {
        let rows = perspective.forward_rows();
        let project = |[u, v]: [f64; 2]| -> Result<[f64; 3], MappingError> {
            let point = rows.map(|[a, b, c]| a * u + b * v + c);
            if point[2] <= 0.0 || point.iter().any(|value| !(*value as f32).is_finite()) {
                return Err(MappingError);
            }
            Ok(point)
        };
        let [mut columns, mut rows] = subdivisions.map(|axis| usize::from(axis).max(1));
        let pixels = [f64::from(extent.width()), f64::from(extent.height())];
        loop {
            let stride = columns + 1;
            let nodes = (0..=rows)
                .flat_map(|y| (0..=columns).map(move |x| (x, y)))
                .map(|(x, y)| {
                    let u = x as f64 / columns as f64;
                    let v = y as f64 / rows as f64;
                    let local = deform(u, v);
                    let position = project(local)?.map(|value| value as f32);
                    if position[2] <= 0.0 || position[..2].iter().any(|value| !(value / position[2]).is_finite()) {
                        return Err(MappingError);
                    }
                    Ok((
                        local,
                        WarpVertex {
                            position,
                            uv: [u as f32, v as f32],
                        },
                    ))
                })
                .collect::<Result<Vec<_>, MappingError>>()?;
            let mut refine = false;
            for y in 0..rows {
                for x in 0..columns {
                    let [a, b, c, d] = [0, 1, stride + 1, stride].map(|i| nodes[y * stride + x + i].0);
                    if !(cross(a, b, c) > 0.0 && cross(a, c, d) > 0.0) {
                        return Err(MappingError);
                    }
                    for (s, t) in [
                        (0.5, 0.0),
                        (1.0, 0.5),
                        (0.5, 1.0),
                        (0.0, 0.5),
                        (0.25, 0.25),
                        (0.5, 0.5),
                        (0.75, 0.75),
                        (0.75, 0.25),
                        (0.25, 0.75),
                    ] {
                        let u = (x as f64 + s) / columns as f64;
                        let v = (y as f64 + t) / rows as f64;
                        let actual = project(deform(u, v))?;
                        let linear = project(std::array::from_fn(|axis| {
                            if s >= t {
                                a[axis] * (1.0 - s) + b[axis] * (s - t) + c[axis] * t
                            } else {
                                a[axis] * (1.0 - t) + c[axis] * s + d[axis] * (t - s)
                            }
                        }))?;
                        let [dx, dy] = std::array::from_fn(|axis| {
                            (actual[axis] / actual[2] - linear[axis] / linear[2]) * pixels[axis]
                        });
                        refine |= dx.hypot(dy) > 0.25;
                    }
                }
            }
            if !refine {
                let boundary = (0..columns)
                    .chain((0..rows).map(|row| row * stride + columns))
                    .chain((1..=columns).rev().map(|column| rows * stride + column))
                    .chain((1..=rows).rev().map(|row| row * stride))
                    .map(|index| nodes[index].0)
                    .collect::<Vec<_>>();
                if !simple_outline(&boundary) {
                    return Err(MappingError);
                }
                let mut vertices = Vec::with_capacity(rows * columns * 6);
                for y in 0..rows {
                    for x in 0..columns {
                        let start = y * stride + x;
                        vertices.extend([0, 1, stride + 1, 0, stride + 1, stride].map(|i| nodes[start + i].1));
                    }
                }
                return Ok(Self {
                    vertices: vertices.into(),
                });
            }
            if columns * 2 > MAX_SEGMENTS || rows * 2 > MAX_SEGMENTS {
                return Err(MappingError);
            }
            columns *= 2;
            rows *= 2;
        }
    }

    /// Projected triangles, each with three consecutive vertices.
    pub fn vertices(&self) -> &[WarpVertex] {
        &self.vertices
    }

    /// Exact size of the packed rendering buffer.
    pub fn byte_len(&self) -> u64 {
        std::mem::size_of_val(self.vertices()) as u64
    }

    pub(super) fn storage_identity(&self) -> *const WarpVertex {
        self.vertices.as_ptr()
    }

    pub(super) fn local(&self, point: Point) -> Option<[f32; 2]> {
        let p = [f64::from(point.x), f64::from(point.y)];
        self.vertices.chunks_exact(3).find_map(|vertices| {
            let screen = |i: usize| {
                let [x, y, w] = vertices[i].position.map(f64::from);
                [x / w, y / w]
            };
            let [a, b, c] = [screen(0), screen(1), screen(2)];
            let determinant = cross(a, b, c);
            let barycentric = [cross(p, b, c), cross(a, p, c), cross(a, b, p)].map(|value| value / determinant);
            if barycentric.iter().any(|value| !value.is_finite() || *value < -2e-6) {
                return None;
            }
            let weights = std::array::from_fn::<_, 3, _>(|i| barycentric[i] / f64::from(vertices[i].position[2]));
            let denominator = weights.iter().sum::<f64>();
            Some(std::array::from_fn(|axis| {
                (weights
                    .iter()
                    .zip(vertices)
                    .map(|(weight, vertex)| weight * f64::from(vertex.uv[axis]))
                    .sum::<f64>()
                    / denominator)
                    .clamp(0.0, 1.0) as f32
            }))
        })
    }
}

fn cross(a: [f64; 2], b: [f64; 2], c: [f64; 2]) -> f64 {
    (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
}

fn simple_outline(boundary: &[[f64; 2]]) -> bool {
    let segments = |index: usize| (boundary[index], boundary[(index + 1) % boundary.len()]);
    for i in 0..boundary.len().saturating_sub(2) {
        let (a, b) = segments(i);
        for j in i + 2..boundary.len() - usize::from(i == 0) {
            let (c, d) = segments(j);
            if (0..2)
                .any(|axis| a[axis].max(b[axis]) < c[axis].min(d[axis]) || c[axis].max(d[axis]) < a[axis].min(b[axis]))
            {
                continue;
            }
            if cross(a, b, c) * cross(a, b, d) <= 0.0 && cross(c, d, a) * cross(c, d, b) <= 0.0 {
                return false;
            }
        }
    }
    true
}
