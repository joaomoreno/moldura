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

/// Computes a responsive square-tile grid layout for the thumbnail gallery.
pub fn compute_gallery_layout(photos: &[PhotoMeta], screen_w: f32, screen_h: f32) -> GalleryLayout {
    if photos.is_empty() || screen_w <= 0.0 {
        return GalleryLayout::default();
    }

    let cols = if screen_w < 480.0 {
        2usize
    } else if screen_w <= 900.0 {
        3usize
    } else if screen_w <= 1400.0 {
        4usize
    } else {
        5usize
    };

    let padding = (screen_w * 0.025).clamp(12.0, 32.0);
    let gap = (screen_w * 0.015).clamp(8.0, 24.0);
    let total_gaps = gap * (cols.saturating_sub(1) as f32);
    let tile_size = ((screen_w - 2.0 * padding - total_gaps) / cols as f32).max(1.0);
    let stride = tile_size + gap;

    let mut tiles = Vec::with_capacity(photos.len());
    for (index, photo) in photos.iter().enumerate() {
        let col = index % cols;
        let row = index / cols;
        let x = padding + col as f32 * stride;
        let y = padding + row as f32 * stride;
        tiles.push(GalleryTile {
            index,
            photo: photo.clone(),
            x,
            y,
            size: tile_size,
        });
    }

    let rows = photos.len().div_ceil(cols);
    let content_h = 2.0 * padding + rows as f32 * tile_size + (rows.saturating_sub(1) as f32) * gap;
    let max_scroll_y = (content_h - screen_h.max(0.0)).max(0.0);

    GalleryLayout {
        tiles,
        max_scroll_y,
    }
}

/// Returns the photo index under `(tap_x, tap_y)` given the current `scroll_y`.
pub fn hit_test(layout: &GalleryLayout, scroll_y: f32, tap_x: f32, tap_y: f32) -> Option<usize> {
    if layout.tiles.is_empty() {
        return None;
    }

    let content_y = tap_y + scroll_y;
    let start = layout.tiles.partition_point(|t| t.y + t.size < content_y);
    for tile in &layout.tiles[start..] {
        if tile.y > content_y {
            break;
        }
        if tap_x >= tile.x
            && tap_x <= tile.x + tile.size
            && content_y >= tile.y
            && content_y <= tile.y + tile.size
        {
            return Some(tile.index);
        }
    }
    None
}

/// Returns only the tiles intersecting `[scroll_y - margin, scroll_y + viewport_h + margin]`,
/// keeping `render_view()` O(visible) even for thousands of photos.
pub(crate) fn visible_tiles(
    layout: &GalleryLayout,
    scroll_y: f32,
    viewport_h: f32,
) -> Vec<GalleryTile> {
    let Some(first) = layout.tiles.first() else {
        return Vec::new();
    };
    let row_margin = first.size * 1.25;
    let top = scroll_y - row_margin;
    let bottom = scroll_y + viewport_h.max(0.0) + row_margin;

    let start = layout.tiles.partition_point(|t| t.y + t.size < top);
    let mut visible = Vec::new();
    for tile in &layout.tiles[start..] {
        if tile.y > bottom {
            break;
        }
        visible.push(tile.clone());
    }
    visible
}

/// Computes a clamped `scroll_y` that centers `index` in the viewport.
pub(crate) fn scroll_y_for_index(layout: &GalleryLayout, index: usize, viewport_h: f32) -> f32 {
    let Some(tile) = layout.tiles.get(index) else {
        return 0.0;
    };
    let center_y = tile.y + tile.size * 0.5;
    (center_y - viewport_h * 0.5).clamp(0.0, layout.max_scroll_y)
}

#[cfg(test)]
mod tests {
    use chrono::Utc;
    use moldura_core::PhotoId;

    use super::*;

    fn make_photos(count: usize) -> Vec<PhotoMeta> {
        (0..count)
            .map(|i| {
                let id = PhotoId::from_content(format!("layout-{i}").as_bytes());
                PhotoMeta {
                    id,
                    filename: format!("20250101T000000Z_{i:012}.jpg"),
                    taken_at: Utc::now(),
                    width: 800,
                    height: 600,
                }
            })
            .collect()
    }

    #[test]
    fn empty_layout_has_no_tiles_and_zero_scroll() {
        let layout = compute_gallery_layout(&[], 1280.0, 800.0);
        assert!(layout.tiles.is_empty());
        assert_eq!(layout.max_scroll_y, 0.0);
        assert_eq!(hit_test(&layout, 0.0, 100.0, 100.0), None);
    }

    #[test]
    fn tiles_do_not_overlap_and_hit_test_accounts_for_scroll() {
        let photos = make_photos(25);
        let layout = compute_gallery_layout(&photos, 800.0, 480.0);
        assert_eq!(layout.tiles.len(), 25);
        assert!(layout.max_scroll_y > 0.0);

        // Verify no pair of tiles overlaps.
        for (i, a) in layout.tiles.iter().enumerate() {
            for b in &layout.tiles[i + 1..] {
                let overlap_x = a.x < b.x + b.size && a.x + a.size > b.x;
                let overlap_y = a.y < b.y + b.size && a.y + a.size > b.y;
                assert!(
                    !(overlap_x && overlap_y),
                    "tiles {} and {} overlap",
                    a.index,
                    b.index
                );
            }
        }

        // Hit-test tile 10 at its center with scroll_y applied.
        let target = &layout.tiles[10];
        let scroll_y = 200.0;
        let tap_x = target.x + target.size * 0.5;
        let tap_y = target.y + target.size * 0.5 - scroll_y;
        assert_eq!(hit_test(&layout, scroll_y, tap_x, tap_y), Some(10));

        // Tap in left padding should miss.
        assert_eq!(hit_test(&layout, scroll_y, 1.0, tap_y), None);
    }

    #[test]
    fn visible_tiles_slices_large_collection() {
        let photos = make_photos(5_000);
        let layout = compute_gallery_layout(&photos, 1280.0, 800.0);
        let visible = visible_tiles(&layout, 4000.0, 800.0);
        assert!(!visible.is_empty());
        assert!(
            visible.len() < 50,
            "expected O(visible) tiles, got {}",
            visible.len()
        );
    }
}
