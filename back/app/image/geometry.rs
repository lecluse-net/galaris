#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pixels {
    pub width: u32,
    pub height: u32,
}
impl Pixels {
    pub const fn new(width: u32, height: u32) -> Self {
        Self { width, height }
    }
    pub fn valid(self) -> bool {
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
pub struct Selection {
    pub pixels: Pixels,
    pub framing: Option<Framing>,
}

#[derive(Clone, Copy, Debug)]
pub struct Framing {
    pub ratio: &'static str,
    pub tier: Option<&'static str>,
}

pub struct SizeResolver {
    pub author: &'static str,
    pub select: fn(&str, Pixels) -> Option<Selection>,
}

pub fn nearest<T>(
    requested: Pixels,
    candidates: impl IntoIterator<Item = (Pixels, T)>,
) -> Option<(Pixels, T)> {
    let (a, b) = (u128::from(requested.width), u128::from(requested.height));
    candidates
        .into_iter()
        .filter(|(p, _)| p.valid())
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
