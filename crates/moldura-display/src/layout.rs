use moldura_core::PhotoMeta;

#[derive(Debug, Clone, PartialEq)]
pub struct GalleryTile {
    pub index: usize,
    pub photo: PhotoMeta,
    pub x: f32,
    pub y: f32,
    pub size: f32,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct GalleryLayout {
    pub tiles: Vec<GalleryTile>,
    pub max_scroll_y: f32,
}

pub fn compute_gallery_layout(
    _photos: &[PhotoMeta],
    _screen_w: f32,
    _screen_h: f32,
) -> GalleryLayout {
    todo!("implemented in issue 005")
}

pub fn hit_test(
    _layout: &GalleryLayout,
    _scroll_y: f32,
    _tap_x: f32,
    _tap_y: f32,
) -> Option<usize> {
    todo!("implemented in issue 005")
}
