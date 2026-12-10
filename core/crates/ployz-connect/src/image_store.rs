//! Pure queries over a Machine's containerd image store observation.

use ployz_core::{ImageSummary, MachineImages};

/// Whether the store holds `image` content for exactly `platform`.
#[must_use]
pub fn holds_platform(store: &MachineImages, image: &str, platform: &str) -> bool {
    stored(store, image).is_some_and(|summary| {
        summary
            .platforms
            .iter()
            .any(|stored| same_platform(stored, platform))
    })
}

/// Whether the store's `image` is exactly the image `image_id`.
#[must_use]
pub fn holds_as(store: &MachineImages, image: &str, image_id: &str) -> bool {
    stored(store, image).is_some_and(|summary| summary.id == image_id)
}

/// Whether the store holds any image under the tag `image`.
#[must_use]
pub fn holds_tag(store: &MachineImages, image: &str) -> bool {
    stored(store, image).is_some()
}

/// Find an image summary in `store` matching `image` by digest or normalized repo tag.
#[must_use]
pub fn stored<'store>(store: &'store MachineImages, image: &str) -> Option<&'store ImageSummary> {
    if !store.containerd_store {
        return None;
    }
    let digest = ployz_core::ImageRef::new(image).content_text();
    store.images.iter().find(|summary| match digest {
        Some(digest) => summary.id == digest,
        None => summary
            .repo_tags
            .iter()
            .any(|tag| ployz_core::same_image_name(tag, image)),
    })
}

/// Docker lists ARM64 with or without its only variant.
#[must_use]
pub fn same_platform(left: &str, right: &str) -> bool {
    left == right
        || matches!(
            (left, right),
            ("linux/arm64", "linux/arm64/v8") | ("linux/arm64/v8", "linux/arm64")
        )
}
