//! Pointer coordinate math for SendInput, kept free of Windows calls so it
//! is tested on every platform.

/// Normalized absolute coordinate (0..=65535 across the virtual screen) for
/// pixel `v`: the smallest value Windows maps back to `v` under both
/// conversions it is known to use (`n * size / 65536` truncated, and
/// `n * (size - 1) / 65535` rounded). Moves are still verified.
pub fn normalize(v: i32, origin: i32, size: i32) -> i32 {
    if size <= 1 {
        return 0;
    }
    let off = i64::from((v - origin).clamp(0, size - 1));
    let d = i64::from(size) - 1;
    ((off * 65535 + d - 1) / d).clamp(0, 65535) as i32
}

/// The pixel Windows lands on for a normalized value, assuming it
/// truncates `n * size / 65536` (used by tests to check `normalize`).
pub fn denormalize_trunc(n: i32, origin: i32, size: i32) -> i32 {
    origin + (i64::from(n) * i64::from(size) / 65536) as i32
}

/// The pixel Windows lands on if it rounds `n * (size - 1) / 65535`.
pub fn denormalize_round(n: i32, origin: i32, size: i32) -> i32 {
    origin + ((i64::from(n) * i64::from(size - 1) + 32767) / 65535) as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every pixel of common screen sizes round-trips under both of the
    /// conversions Windows is known to use, including the far edge.
    #[test]
    fn normalization_round_trips() {
        for (origin, size) in [
            (0, 1024),
            (0, 768),
            (0, 1920),
            (0, 1080),
            (-1920, 3840),
            (0, 7680),
            (-2560, 5120),
            (0, 2),
        ] {
            for v in origin..origin + size {
                let n = normalize(v, origin, size);
                assert!((0..=65535).contains(&n));
                assert_eq!(denormalize_trunc(n, origin, size), v, "trunc {v} of {size}");
                assert_eq!(denormalize_round(n, origin, size), v, "round {v} of {size}");
            }
        }
        assert_eq!(normalize(5, 0, 1), 0);
        assert_eq!(normalize(-50, 0, 100), 0);
        assert_eq!(normalize(500, 0, 100), 65535);
    }
}
