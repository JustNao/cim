//! An example measurement: how sharp the image is under a zone or a line, from the
//! steps between neighbouring pixels. To compare media showing the same thing: what
//! is in the image counts as much as its focus.

use cim_plugin::{Area, Curve, Measure, MeasureInfo, Probe, Result};

/// The curve's points.
const BINS: usize = 64;

struct Sharpness;

impl Measure for Sharpness {
    fn info() -> MeasureInfo {
        MeasureInfo {
            probes: vec![Probe::Zone, Probe::Line],
            values: vec![
                (
                    "Gradient".into(),
                    "Mean step from a pixel to the next, across and down".into(),
                ),
                (
                    "Steepest".into(),
                    "The step only 1 % of the pixels exceed: the edges'".into(),
                ),
            ],
            curve: Some(("Steps".into(), "levels a pixel".into())),
        }
    }

    fn measure(area: &Area) -> Result<Vec<f64>> {
        let mut g = gradients(area);
        if g.is_empty() {
            return Ok(vec![f64::NAN; 2]);
        }
        let mean = g.iter().map(|&v| v as f64).sum::<f64>() / g.len() as f64;
        let k = (g.len() - 1) * 99 / 100;
        let (_, steepest, _) = g.select_nth_unstable_by(k, f32::total_cmp);
        Ok(vec![mean, *steepest as f64])
    }

    /// The share of the pixels, in %, by their gradient.
    fn curve(area: &Area) -> Result<Option<Curve>> {
        let g = gradients(area);
        let end = g.iter().copied().fold(0.0, f32::max);
        if end == 0.0 {
            return Ok(None);
        }
        let mut values = vec![0.0; BINS];
        for v in &g {
            let bin = v / end * (BINS - 1) as f32;
            values[bin.round() as usize] += 100.0 / g.len() as f32;
        }
        let end = end as f64;
        Ok(Some(Curve { values, end }))
    }
}

/// Each pixel's gradient, where its right and lower neighbours are under the probe
/// too (along a line, the next one).
fn gradients(area: &Area) -> Vec<f32> {
    let v = area.intensities();
    let w = area.width;
    let step = |a: usize, b: usize| v[b] - v[a];
    let all: Vec<f32> = match area.probe {
        Probe::Line => (1..w).map(|x| step(x - 1, x).abs()).collect(),
        _ => (1..area.height)
            .flat_map(|y| (1..w).map(move |x| (y - 1) * w + x - 1))
            .map(|k| step(k, k + 1).hypot(step(k, k + w)))
            .collect(),
    };
    // NaN: a neighbour is outside the probe.
    all.into_iter().filter(|g| g.is_finite()).collect()
}

cim_plugin::export_plugin! { measure: Sharpness }

#[cfg(test)]
mod tests {
    use super::*;
    use cim_plugin::Samples;

    #[test]
    fn a_ramp_is_as_steep_as_its_step() {
        let v: Vec<u16> = (0..64).map(|k| k % 8 * 3).collect();
        let area = Area::whole(8, 8, 1, Samples::U16(&v));
        assert_eq!(Sharpness::measure(&area).unwrap(), [3.0, 3.0]);
        let one = Area::whole(1, 1, 1, Samples::U16(&v[..1]));
        assert!(Sharpness::measure(&one).unwrap()[0].is_nan());
    }
}
