pub mod keys;

pub fn stream_preset(preset: &str) -> Option<(i32, &'static str)> {
    match preset {
        "balanced_60" => Some((60, "balanced")),
        "smooth_144" => Some((144, "balanced")),
        "ultra_240" => Some((240, "best")),
        _ => None,
    }
}
