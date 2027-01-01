use image::DynamicImage;
use ratatui_image::{
    Resize, ResizeEncodeRender,
    picker::{Picker, ProtocolType},
    protocol::StatefulProtocol,
};
use std::collections::HashMap;

const ART_RADIUS_NORMAL: u32 = 6;
const ART_RADIUS_FULL: u32 = 2;

fn with_rounded_corners(img: &DynamicImage, radius_pct: u32) -> DynamicImage {
    let mut rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    let r = ((w.min(h) * radius_pct / 100) as f64).max(4.0);
    for y in 0..h {
        for x in 0..w {
            let corner = match (
                x < r as u32,
                x >= w.saturating_sub(r as u32),
                y < r as u32,
                y >= h.saturating_sub(r as u32),
            ) {
                (true, _, true, _) => Some((r as u32, r as u32)),
                (_, true, true, _) => Some((w - r as u32, r as u32)),
                (true, _, _, true) => Some((r as u32, h - r as u32)),
                (_, true, _, true) => Some((w - r as u32, h - r as u32)),
                _ => None,
            };
            if let Some((cx, cy)) = corner {
                let dx = x as f64 - cx as f64;
                let dy = y as f64 - cy as f64;
                if dx * dx + dy * dy > r * r {
                    rgba.put_pixel(x, y, image::Rgba([0, 0, 0, 0]));
                }
            }
        }
    }
    DynamicImage::ImageRgba8(rgba)
}

/// Apply the configured image protocol to `picker`. `auto_protocol` is the protocol detected at
/// startup via `Picker::from_query_stdio()`; selecting "auto" restores it so switching back from a
/// manually-forced (possibly unsupported) protocol re-discovers the best mode without a restart.
pub fn apply_image_protocol(picker: &mut Picker, protocol: &str, auto_protocol: ProtocolType) {
    match protocol {
        "halfblocks" => picker.set_protocol_type(ProtocolType::Halfblocks),
        "sixel" => picker.set_protocol_type(ProtocolType::Sixel),
        "kitty" => picker.set_protocol_type(ProtocolType::Kitty),
        "iterm2" => picker.set_protocol_type(ProtocolType::Iterm2),
        _ => {
            // "auto" or unknown: restore the protocol detected at startup. On Windows, terminal
            // graphics protocols aren't supported, so fall back to halfblocks.
            if cfg!(target_os = "windows") {
                picker.set_protocol_type(ProtocolType::Halfblocks);
            } else {
                picker.set_protocol_type(auto_protocol);
            }
        }
    }
}

/// Pre-encodes a thumbnail protocol for the fixed `THUMB_W × 2` cell thumbnail rect so
/// draw-time `needs_resize` returns `None` and rendering never blocks on encoding.
pub fn encode_thumb_protocol(picker: &Picker, img: DynamicImage) -> StatefulProtocol {
    let mut proto = picker.new_resize_protocol(img);
    let area = ratatui::layout::Size {
        width: crate::ui::THUMB_W,
        height: 2,
    };
    if let Some(sz) = proto.needs_resize(&Resize::Fit(None), area) {
        proto.resize_encode(&Resize::Fit(None), sz);
    }
    proto
}

/// The current cover with its corners already rounded, for the Now Playing bar and for Big Art
/// Mode. Prepared off the UI thread: rounding goes through every pixel.
#[derive(Debug)]
pub struct CoverImages {
    pub normal: DynamicImage,
    pub full: DynamicImage,
}

impl CoverImages {
    pub fn new(img: &DynamicImage) -> Self {
        Self {
            normal: with_rounded_corners(img, ART_RADIUS_NORMAL),
            full: with_rounded_corners(img, ART_RADIUS_FULL),
        }
    }
}

/// Recreate the normal/full album-art protocols from the cached cover (if any), forcing the
/// terminal to retransmit at current dimensions. No-op when no artwork is cached.
pub fn refresh_album_art(
    cover: &Option<CoverImages>,
    picker: &mut Picker,
    album_art: &mut Option<StatefulProtocol>,
    album_art_full: &mut Option<StatefulProtocol>,
) {
    if let Some(cover) = cover {
        *album_art = Some(picker.new_resize_protocol(cover.normal.clone()));
        *album_art_full = Some(picker.new_resize_protocol(cover.full.clone()));
    }
}

pub fn rebuild_all_thumbnails(
    thumbnail_images: &HashMap<String, DynamicImage>,
    picker: &mut Picker,
) -> HashMap<String, StatefulProtocol> {
    thumbnail_images
        .iter()
        .map(|(url, img)| (url.clone(), picker.new_resize_protocol(img.clone())))
        .collect()
}

/// Upper bound on cached thumbnails; past this the least-recently-visible entries are dropped.
pub const MAX_THUMBS: usize = 300;

/// Tracks when each cached thumbnail URL was last on screen so the thumbnail maps can be
/// trimmed to `MAX_THUMBS` by evicting the least-recently-used entries.
#[derive(Default)]
pub struct ThumbLru {
    last_used: HashMap<String, u64>,
    clock: u64,
}

impl ThumbLru {
    /// Mark `url` as just used (call for every visible cached thumbnail and on insert).
    pub fn touch(&mut self, url: &str) {
        self.clock += 1;
        match self.last_used.get_mut(url) {
            Some(t) => *t = self.clock,
            None => {
                self.last_used.insert(url.to_string(), self.clock);
            }
        }
    }

    /// Evict least-recently-used URLs until at most `max` remain; returns the evicted URLs.
    pub fn evict(&mut self, max: usize) -> Vec<String> {
        let excess = self.last_used.len().saturating_sub(max);
        if excess == 0 {
            return Vec::new();
        }
        let mut by_age: Vec<(u64, String)> =
            self.last_used.iter().map(|(u, t)| (*t, u.clone())).collect();
        by_age.sort_unstable();
        let evicted: Vec<String> = by_age.into_iter().take(excess).map(|(_, u)| u).collect();
        for u in &evicted {
            self.last_used.remove(u);
        }
        evicted
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lru_evicts_oldest_first() {
        let mut lru = ThumbLru::default();
        for u in ["a", "b", "c", "d"] {
            lru.touch(u);
        }
        lru.touch("a"); // a is now newest
        assert_eq!(lru.evict(2), vec!["b".to_string(), "c".to_string()]);
        assert!(lru.evict(2).is_empty());
    }
}
