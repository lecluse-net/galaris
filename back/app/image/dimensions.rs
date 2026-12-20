#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Pixels {
    pub width: u32,
    pub height: u32,
}
impl Pixels {
    pub(crate) const fn new(width: u32, height: u32) -> Self {
        Self { width, height }
    }
    pub(crate) fn valid(self) -> bool {
        self.width > 0 && self.height > 0
    }
}

impl std::fmt::Display for Pixels {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}x{}", self.width, self.height)
    }
}

/// A model may use explicit pixels or a native framing and resolution tier.
/// The transport owns its field names and never changes the configured model.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Selection {
    pub pixels: Pixels,
    pub framing: Option<Framing>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Framing {
    pub ratio: &'static str,
    pub tier: Option<&'static str>,
}

pub(crate) struct SizeResolver {
    pub author: &'static str,
    pub select: fn(&str, Pixels) -> Option<Selection>,
}

/// An explicit publisher scopes the rules. A bare alias must match exactly
/// one author, independent of registration order.
pub(crate) fn resolve(author: Option<&str>, name: &str, requested: Pixels) -> Option<Selection> {
    let mut matches = crate::modules::IMAGE_SIZE_RESOLVERS
        .iter()
        .filter(|entry| author.is_none_or(|id| entry.author.eq_ignore_ascii_case(id)))
        .filter_map(|entry| (entry.select)(name, requested));
    let selected = matches.next()?;
    matches.next().is_none().then_some(selected)
}

pub(crate) fn nearest<T>(
    requested: Pixels,
    candidates: impl IntoIterator<Item = (Pixels, T)>,
) -> Option<(Pixels, T)> {
    let (a, b) = (u128::from(requested.width), u128::from(requested.height));
    candidates
        .into_iter()
        .filter(|(p, _)| {
            p.valid()
                && p.width <= 8192
                && p.height <= 8192
                && u64::from(p.width) * u64::from(p.height) <= 33_554_432
        })
        .min_by_key(|(p, _)| {
            let (w, h) = (u128::from(p.width), u128::from(p.height));
            if w >= a && h >= b {
                (false, (w * b).max(h * a), w * h, 0, w, h)
            } else {
                let (dx, dy) = (w.abs_diff(a) * b, h.abs_diff(b) * a);
                (true, dx.max(dy), dx + dy, u128::MAX - w * h, w, h)
            }
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_image_sizes_prefer_covering_then_use_the_closest_model_limit() {
        for (requested, expected) in [
            (Pixels::new(1200, 900), Pixels::new(1792, 1024)),
            (Pixels::new(2000, 1100), Pixels::new(1792, 1024)),
        ] {
            let selected = resolve(Some("openai"), "dall-e-3", requested).unwrap();
            assert_eq!(selected.pixels, expected);
        }
        let target = Pixels::new(500, 500);
        assert!(resolve(Some("unknown"), "image", target).is_none());
        assert!(resolve(Some("another"), "nano-banana-3", target).is_none());
        assert!(resolve(None, "gpt-image-2-nano-banana-3", target).is_none());
    }
}
