//! The transparent-border pass: which box a texture yields, what a crop keeps,
//! and what the plan compensates for.
//!
//! The crop box is measured from a coverage plane, so every case here is
//! synthesized: the tests say exactly which pixels are covered and assert the box
//! that follows, including the padding, the clamping at the texture's edges and
//! the share of the texture a crop has to remove to be worth doing. The
//! compensation is asserted against the delivery's own sprite rule, so a crop
//! that moved the artwork would fail here rather than in a rendered scene.

use framewright::core::geometry::Rect;
use image::{Rgba, RgbaImage};
use tdsheep_forge::compile::map::MapAsset;
use tdsheep_forge::delivery::map::{asset_spec, sprite_transform};
use tdsheep_forge::optimize::crop::{crop_box, cropped_asset, cropped_view};
use tdsheep_forge::optimize::measure::CoveragePlane;
use tdsheep_forge::optimize::{CROP_PADDING, MAXIMUM_CROP_AREA, svg_header};

mod support;

/// Returns a coverage plane whose covered pixels are exactly `box_px`.
fn covered(size: u32, box_px: [u32; 4]) -> CoveragePlane {
    let [x0, y0, width, height] = box_px;
    let image = RgbaImage::from_fn(size, size, |x, y| {
        let inside = (x0..x0 + width).contains(&x) && (y0..y0 + height).contains(&y);
        Rgba(if inside {
            [255, 255, 255, 255]
        } else {
            [0, 0, 0, 0]
        })
    });
    CoveragePlane::from_alpha(&image)
}

/// Returns the transparent rectangle a texture's view box covers.
fn bounds() -> Rect {
    Rect::new(-4.0, 8.0, 12.0, 20.0)
}

#[test]
fn a_border_is_removed_with_the_recorded_padding() {
    let plane = covered(64, [16, 20, 8, 4]);
    assert_eq!(
        crop_box(&plane, CROP_PADDING, MAXIMUM_CROP_AREA),
        Some([14, 18, 12, 8])
    );
}

#[test]
fn the_padding_is_clamped_to_the_texture() {
    let plane = covered(64, [0, 0, 4, 4]);
    assert_eq!(
        crop_box(&plane, CROP_PADDING, MAXIMUM_CROP_AREA),
        Some([0, 0, 6, 6])
    );
    let plane = covered(16, [12, 12, 4, 4]);
    assert_eq!(
        crop_box(&plane, CROP_PADDING, MAXIMUM_CROP_AREA),
        Some([10, 10, 6, 6])
    );
}

#[test]
fn a_texture_that_draws_nothing_is_not_cropped() {
    let plane = covered(64, [0, 0, 0, 0]);
    assert_eq!(crop_box(&plane, CROP_PADDING, MAXIMUM_CROP_AREA), None);
}

#[test]
fn a_crop_that_removes_too_little_is_skipped() {
    // A crop that would keep almost the whole texture, padding included, is not
    // worth a new file.
    let plane = covered(64, [0, 0, 62, 62]);
    assert_eq!(crop_box(&plane, CROP_PADDING, MAXIMUM_CROP_AREA), None);
    let plane = covered(64, [0, 0, 50, 50]);
    assert_eq!(
        crop_box(&plane, CROP_PADDING, MAXIMUM_CROP_AREA),
        Some([0, 0, 52, 52])
    );

    // A box that keeps exactly the recorded share is kept as it is, and a box
    // one row smaller is cropped: the comparison is inclusive.
    let plane = covered(20, [0, 0, 19, 20]);
    assert_eq!(crop_box(&plane, 0, MAXIMUM_CROP_AREA), None);
    let plane = covered(20, [0, 0, 18, 20]);
    assert_eq!(crop_box(&plane, 0, MAXIMUM_CROP_AREA), Some([0, 0, 18, 20]));
}

#[test]
fn the_view_rect_of_a_crop_starts_where_its_artwork_starts() {
    let bounds = bounds();
    let view = cropped_view(bounds, 2.0, [6, 10, 20, 12]).expect("the box yields a view rect");
    assert_eq!(view.x_min, bounds.x_min + 3.0);
    assert_eq!(view.y_min, bounds.y_min + 5.0);
    assert_eq!(view.width(), 10.0);
    assert_eq!(view.height(), 6.0);
    assert_eq!(cropped_view(bounds, 0.0, [0, 0, 1, 1]), None);
}

#[test]
fn a_cropped_asset_declares_the_box_and_keeps_the_artwork_in_place() {
    let plan = support::background_map("m1");
    let asset = plan
        .assets
        .first()
        .expect("the fixture draws one asset")
        .clone();
    let path = String::from("res://framewright/maps/m1/symbols/fixture.svg");
    let before = asset_spec(&asset, &path);
    let original = svg_header(&before.svg).expect("the fixture's markup is generated");
    assert_eq!(drawn_rect(&before), view_rect(&asset));

    // The fixture's artwork fills its own view box, so a crop is only possible
    // when a pass measured a margin; the box below removes the outer quarter of
    // the texture on the right and bottom.
    let box_px = [
        0,
        0,
        (original.width * 0.75).round() as u32,
        (original.height * 0.75).round() as u32,
    ];
    let cropped = cropped_asset(&asset, box_px).expect("the asset is cropped");
    assert_ne!(cropped.key, asset.key);
    let after = asset_spec(&cropped, &path);
    let declared = svg_header(&after.svg).expect("the cropped markup is generated");

    assert_eq!(declared.width, box_px[2] as f32);
    assert_eq!(declared.height, box_px[3] as f32);
    assert_eq!(declared.view[0], original.view[0]);
    assert_eq!(declared.view[1], original.view[1]);
    assert_eq!(
        (declared.view[2] * after.raster_scale as f32).round(),
        box_px[2] as f32
    );
    assert_eq!(after.raster_scale, before.raster_scale);

    // The artwork keeps its place: the sprite starts where the box starts, so a
    // texture pixel at the crop's origin is drawn where the same pixel was drawn
    // before, and the drawn size shrinks by exactly the removed pixels.
    let scale = transform(&after)[0] as f32;
    assert_eq!(transform(&after)[0], transform(&before)[0]);
    assert_eq!(transform(&after)[4], transform(&before)[4]);
    assert_eq!(transform(&after)[5], transform(&before)[5]);
    assert_eq!(scale, 1.0 / asset.raster_scale as f32);
    assert_eq!(
        drawn_rect(&after),
        edge_rect(&cropped_view(asset.bounds, asset.raster_scale, box_px).expect("a view rect"))
    );
}

#[test]
fn a_crop_that_starts_inside_the_texture_moves_the_sprite_with_it() {
    let plan = support::background_map("m1");
    let asset = plan
        .assets
        .first()
        .expect("the fixture draws one asset")
        .clone();
    let path = String::from("res://framewright/maps/m1/symbols/fixture.svg");
    let before = asset_spec(&asset, &path);
    let box_px = [4, 6, 6, 4];
    let cropped = cropped_asset(&asset, box_px).expect("the asset is cropped");
    let after = asset_spec(&cropped, &path);
    let scale = transform(&after)[0];

    // The compensation is exactly the cropped origin: the content that was at
    // the box's origin is drawn at the plan-space point it was drawn at before.
    assert_eq!(
        transform(&after)[4],
        transform(&before)[4] + f64::from(box_px[0]) * scale
    );
    assert_eq!(
        transform(&after)[5],
        transform(&before)[5] + f64::from(box_px[1]) * scale
    );
    assert_eq!(
        cropped.bounds.width(),
        box_px[2] as f32 / after.raster_scale as f32
    );
}

#[test]
fn a_document_that_is_not_the_generated_form_is_not_cropped() {
    let asset = MapAsset {
        shared: false,
        key: String::from("fixture"),
        svg: String::from("<svg width=\"4\" height=\"4\"></svg>"),
        geometry: None,
        bounds: bounds(),
        raster: None,
        raster_scale: 2.0,
        format: tdsheep_forge::compile::map::MapAssetFormat::Svg,
        effect_kind: None,
        coverage_color: None,
        compression: None,
    };
    assert_eq!(cropped_asset(&asset, [1, 1, 2, 2]), None);
}

/// Returns the plan-space rectangle one asset's own view box covers.
fn view_rect(asset: &MapAsset) -> Rect {
    asset.bounds
}

/// Returns one rectangle as the edges a comparison uses.
fn edge_rect(rect: &Rect) -> Rect {
    Rect::new(rect.x_min, rect.y_min, rect.x_max, rect.y_max)
}

/// Returns the sprite transform one asset's spec carries.
fn transform(spec: &tdsheep_forge::export::AssetSpec) -> [f64; 6] {
    sprite_transform(spec).0
}

/// Returns the plan-space rectangle one asset's sprite covers.
///
/// The sprite draws the texture's own pixels, so its rectangle is the view rect
/// the asset declares: this is what a crop must keep the artwork inside.
fn drawn_rect(spec: &tdsheep_forge::export::AssetSpec) -> Rect {
    let transform = transform(spec);
    Rect::new(
        transform[4] as f32,
        transform[5] as f32,
        (transform[4] + spec.bounds[2]) as f32,
        (transform[5] + spec.bounds[3]) as f32,
    )
}
