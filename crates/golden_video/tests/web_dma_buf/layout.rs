use std::fs::File;
use std::os::fd::AsFd;

use super::*;

#[test]
fn presets_each_plane_of_a_modified_image_with_its_exact_fd_offset_and_pitch() {
    let file = File::open("/dev/null").unwrap();
    let layouts = [
        PlaneLayout { offset: 0, pitch: 128 },
        PlaneLayout {
            offset: 4096,
            pitch: 64,
        },
        PlaneLayout {
            offset: 8192,
            pitch: 32,
        },
        PlaneLayout {
            offset: 12_288,
            pitch: 16,
        },
    ];
    let planes = layouts.map(|layout| (layout, file.as_fd()));
    let source = BorrowedImage {
        extent: Extent2D::new(24, 16).unwrap(),
        format: PixelFormat::Bgra8Unorm,
        modifier: 0x0300_0000_fedc_ba98,
        planes: &planes,
    };
    let values = attributes(&source, true).unwrap();
    let pairs = values[..values.len() - 1]
        .chunks_exact(2)
        .map(|pair| (pair[0], pair[1]))
        .collect::<std::collections::BTreeMap<_, _>>();
    assert_eq!(values.last(), Some(&egl::ATTRIB_NONE));
    assert_eq!(pairs[&LINUX_DRM_FOURCC], u32::from_le_bytes(*b"AR24") as egl::Attrib);
    for (index, layout) in layouts.iter().enumerate() {
        assert_eq!(pairs[&FD[index]], file.as_raw_fd() as egl::Attrib);
        assert_eq!(pairs[&OFFSET[index]], layout.offset as egl::Attrib);
        assert_eq!(pairs[&PITCH[index]], layout.pitch as egl::Attrib);
        assert_eq!(pairs[&MODIFIER_LO[index]], 0xfedc_ba98_u32 as egl::Attrib);
        assert_eq!(pairs[&MODIFIER_HI[index]], 0x0300_0000);
    }
    assert!(attributes(&source, false).is_err());
}

#[test]
fn a_legacy_driver_accepts_implicit_layout_and_rejects_unrepresentable_offsets() {
    let file = File::open("/dev/null").unwrap();
    let mut source = BorrowedImage {
        extent: Extent2D::new(1, 1).unwrap(),
        format: PixelFormat::Rgba8Unorm,
        modifier: DRM_MOD_INVALID,
        planes: &[(PlaneLayout { offset: 0, pitch: 4 }, file.as_fd())],
    };
    assert_eq!(attributes(&source, false).unwrap().len(), 13);
    let invalid = [(
        PlaneLayout {
            offset: u64::MAX,
            pitch: 4,
        },
        file.as_fd(),
    )];
    source.planes = &invalid;
    assert!(attributes(&source, false).is_err());
}
