use super::*;

#[test]
fn mesh_respects_mirrored_perspective_crop_and_raster_tiles() {
    let crop = UnitRect {
        x: 0.1,
        y: 0.2,
        width: 0.5,
        height: 0.6,
    };
    let quad = Quad {
        corners: [
            Point { x: 0.9, y: 0.1 },
            Point { x: 0.1, y: 0.18 },
            Point { x: 0.18, y: 0.86 },
            Point { x: 0.84, y: 0.94 },
        ],
    };
    let perspective = ProjectiveMapping::new(crop, quad).unwrap();
    let deform = |u: f64, v: f64| [u, v + 0.4 * u * (1.0 - u) * (1.0 - v)];
    let mesh = WarpMesh::tessellate(&perspective, Extent2D::new(1920, 1080).unwrap(), [4, 4], deform).unwrap();
    assert!(mesh.vertices().len() > 6 * 4 * 4);
    let rows = perspective.forward_rows();
    let [u, v] = deform(0.5, 0.5);
    let [x, y, w] = rows.map(|[a, b, c]| a * u + b * v + c);
    let target = Point {
        x: (x / w) as f32,
        y: (y / w) as f32,
    };
    let mapping = perspective.with_mesh(mesh);
    let [u, v] = mapping.source_coordinate(target).unwrap();
    assert!((u - 0.35).abs() < 1e-5 && (v - 0.5).abs() < 1e-5);
    let viewport = UnitRect {
        x: 0.25,
        y: 0.25,
        width: 0.5,
        height: 0.5,
    };
    let tile = mapping.in_viewport(viewport).unwrap();
    let [tile_u, tile_v] = tile
        .source_coordinate(Point {
            x: (target.x - viewport.x) / viewport.width,
            y: (target.y - viewport.y) / viewport.height,
        })
        .unwrap();
    assert!((tile_u - u).abs() < 1e-5 && (tile_v - v).abs() < 1e-5);
}

#[test]
fn mesh_rejects_nonfinite_and_folded_warps() {
    let mapping = ProjectiveMapping::new(UnitRect::FULL, Quad::default()).unwrap();
    let extent = Extent2D::new(1280, 720).unwrap();
    assert!(WarpMesh::tessellate(&mapping, extent, [8, 8], |u, v| [u, v + 8.0 * v * (1.0 - v)]).is_err());
    assert!(WarpMesh::tessellate(&mapping, extent, [8, 8], |u, _| [u, f64::NAN]).is_err());
}
