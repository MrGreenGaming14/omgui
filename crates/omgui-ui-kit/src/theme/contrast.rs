//! WCAG contrast and alpha compositing on an opaque sRGB backdrop.

pub type Rgb = [f32; 3];

pub fn luminance(c: Rgb) -> f32 {
    fn linear(v: f32) -> f32 { if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) } }
    0.2126 * linear(c[0]) + 0.7152 * linear(c[1]) + 0.0722 * linear(c[2])
}

pub fn ratio(a: f32, b: f32) -> f32 { (a.max(b) + 0.05) / (a.min(b) + 0.05) }

pub fn over(top: [f32; 4], under: Rgb) -> Rgb {
    let a = top[3];
    [top[0] * a + under[0] * (1.0 - a), top[1] * a + under[1] * (1.0 - a), top[2] * a + under[2] * (1.0 - a)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translucent_text_is_measured_against_its_backdrop() {
        let black = [0.0; 3];
        let white = [1.0; 3];
        let half_white = [1.0, 1.0, 1.0, 0.5];
        assert!((ratio(luminance(white), luminance(black)) - 21.0).abs() < 1e-5);
        assert!((ratio(luminance(over(half_white, black)), luminance(black)) - 5.28).abs() < 0.01);
        assert_eq!(ratio(luminance(over(half_white, white)), luminance(white)), 1.0);
    }
}
