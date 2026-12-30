//! Phase 2 `vexil-viz-ir` extensions: CVD OKLab contrast, ribbons, hist+ECDF, auto-raster.
//! Pure `std`, zero `unsafe`, MSRV `rustc 1.63.0`, zero external crates.

use crate::sha256_hex;
use crate::viz_ir::{verify_scene, VizAxis, VizLayer, VizLayerKind, VizScale, VizScene};
use std::fmt::Write;

const W: f64 = 640.0;
const H: f64 = 360.0;
const PAD: f64 = 48.0;
const VIRIDIS: &[&str] = &["#440154", "#3b528b", "#21918c", "#5ec962", "#fde725"];

fn srgb_to_lin(u: u8) -> f64 {
    let c = u as f64 / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn parse_hex(s: &str) -> Result<(f64, f64, f64), String> {
    let b = s.as_bytes();
    if b.len() != 7 || b[0] != b'#' || !b[1..].iter().all(|c| c.is_ascii_hexdigit()) {
        return Err(format!("invalid #RRGGBB `{}`", s));
    }
    let r = u8::from_str_radix(&s[1..3], 16).map_err(|_| s.to_string())?;
    let g = u8::from_str_radix(&s[3..5], 16).map_err(|_| s.to_string())?;
    let bl = u8::from_str_radix(&s[5..7], 16).map_err(|_| s.to_string())?;
    Ok((srgb_to_lin(r), srgb_to_lin(g), srgb_to_lin(bl)))
}

fn deuteranopia_oklab(rgb: (f64, f64, f64)) -> (f64, f64, f64) {
    let (r, g, b) = rgb;
    let dr = (0.367322 * r + 0.860646 * g - 0.227968 * b).clamp(0.0, 1.0);
    let dg = (0.280085 * r + 0.672501 * g + 0.047413 * b).clamp(0.0, 1.0);
    let db = (-0.011820 * r + 0.042940 * g + 0.968881 * b).clamp(0.0, 1.0);
    let l = (0.4122214708 * dr + 0.5363325363 * dg + 0.0514459929 * db).cbrt();
    let m = (0.2119034982 * dr + 0.6806995451 * dg + 0.1073969566 * db).cbrt();
    let s = (0.0883024619 * dr + 0.2817188376 * dg + 0.6299787005 * db).cbrt();
    (
        0.2104542553 * l + 0.7936177850 * m - 0.0040720468 * s,
        1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s,
        0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s,
    )
}

pub fn cvd_min_delta_e(hex_colors: &[&str]) -> Result<f64, String> {
    let mut labs = Vec::with_capacity(hex_colors.len());
    for h in hex_colors {
        labs.push(deuteranopia_oklab(parse_hex(h)?));
    }
    if labs.len() <= 1 {
        return Ok(100.0);
    }
    let mut min_d = f64::INFINITY;
    for i in 0..labs.len() {
        for j in (i + 1)..labs.len() {
            let d = ((labs[i].0 - labs[j].0).powi(2)
                + (labs[i].1 - labs[j].1).powi(2)
                + (labs[i].2 - labs[j].2).powi(2))
            .sqrt()
                * 100.0;
            if d < min_d {
                min_d = d;
            }
        }
    }
    Ok(min_d)
}

fn bounds(vals: &[f64]) -> (f64, f64) {
    let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
    for &v in vals {
        if v < lo {
            lo = v;
        }
        if v > hi {
            hi = v;
        }
    }
    if (hi - lo).abs() < 1e-12 {
        let pad = 0.5_f64.max(lo.abs() * 1e-6);
        (lo - pad, hi + pad)
    } else {
        (lo, hi)
    }
}

fn map_pt(v: f64, lo: f64, hi: f64, a: f64, b: f64) -> f64 {
    a + (v - lo) / (hi - lo) * (b - a)
}

fn esc_xml(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn check_scene(
    title: &str,
    kind: VizLayerKind,
    x: &[f64],
    y: &[f64],
    xu: &str,
    yu: &str,
    yd: (f64, f64),
    sha: &str,
) -> String {
    let scene = VizScene {
        title: title.to_string(),
        width: W as u32,
        height: H as u32,
        x_axis: VizAxis {
            label: "x".into(),
            unit: xu.into(),
            scale: VizScale::Linear,
            domain: bounds(x),
        },
        y_axis: VizAxis {
            label: "y".into(),
            unit: yu.into(),
            scale: VizScale::Linear,
            domain: yd,
        },
        colormap: "viridis".into(),
        facet_sync: false,
        data_sha256: sha.into(),
        code_sha256: sha.into(),
        layers: vec![VizLayer {
            name: "main".into(),
            kind,
            x: x.to_vec(),
            y: y.to_vec(),
            y_err: vec![],
            x_unit: xu.into(),
            y_unit: yu.into(),
            color_hex: "#0072B2".into(),
            alpha: 0.9,
        }],
    };
    let m = verify_scene(&scene);
    m.sha
}

pub fn render_line_band_svg(
    title: &str,
    x: &[f64],
    y: &[f64],
    band: &[f64],
    x_unit: &str,
    y_unit: &str,
) -> Result<String, String> {
    if x.len() < 2 || x.len() != y.len() || y.len() != band.len() {
        return Err("lengths must match and be >= 2".into());
    }
    if x.iter().chain(y).chain(band).any(|v| !v.is_finite()) || band.iter().any(|&b| b < 0.0) {
        return Err("non-finite value or negative band".into());
    }
    let (x0, x1) = bounds(x);
    let mut ys = Vec::with_capacity(y.len() * 2);
    for i in 0..y.len() {
        ys.push(y[i] - band[i]);
        ys.push(y[i] + band[i]);
    }
    let (y0, y1) = bounds(&ys);
    let sha = check_scene(
        title,
        VizLayerKind::Ribbon,
        x,
        y,
        x_unit,
        y_unit,
        (y0, y1),
        &sha256_hex(format!("{:?}{:?}{:?}", x, y, band).as_bytes()),
    );
    let (mut poly, mut line) = (String::new(), String::new());
    for i in 0..x.len() {
        let px = map_pt(x[i], x0, x1, PAD, W - PAD);
        let _ = write!(
            poly,
            "{:.1},{:.1} ",
            px,
            map_pt(y[i] + band[i], y0, y1, H - PAD, PAD)
        );
        let _ = write!(
            line,
            "{:.1},{:.1} ",
            px,
            map_pt(y[i], y0, y1, H - PAD, PAD)
        );
    }
    for i in (0..x.len()).rev() {
        let _ = write!(
            poly,
            "{:.1},{:.1} ",
            map_pt(x[i], x0, x1, PAD, W - PAD),
            map_pt(y[i] - band[i], y0, y1, H - PAD, PAD)
        );
    }
    Ok(format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 640 360\"><metadata>sha256:{}</metadata><text x=\"320\" y=\"24\" text-anchor=\"middle\">{}</text><polygon points=\"{}\" fill=\"#0072B2\" fill-opacity=\"0.25\"/><polyline points=\"{}\" fill=\"none\" stroke=\"#0072B2\" stroke-width=\"2\"/></svg>",
        sha,
        esc_xml(title),
        poly.trim(),
        line.trim()
    ))
}

pub fn render_hist_ecdf_svg(
    title: &str,
    data: &[f64],
    bins: usize,
    unit: &str,
) -> Result<String, String> {
    if data.is_empty() || !(1..=256).contains(&bins) || data.iter().any(|v| !v.is_finite()) {
        return Err("invalid data or bins".into());
    }
    let (d0, d1) = bounds(data);
    let mut counts = vec![0usize; bins];
    for &v in data {
        let mut idx = ((v - d0) / (d1 - d0) * bins as f64) as usize;
        if idx >= bins {
            idx = bins - 1;
        }
        counts[idx] += 1;
    }
    let max_c = (*counts.iter().max().unwrap_or(&1)).max(1) as f64;
    let sha = sha256_hex(format!("{:?}:{}", data, bins).as_bytes());
    let mut body = String::new();
    let bw = (W - 2.0 * PAD) / bins as f64;
    let (mut cum, mut ecdf) = (0usize, String::new());
    for (i, &c) in counts.iter().enumerate() {
        let bh = c as f64 / max_c * (H - 2.0 * PAD);
        let rx = PAD + i as f64 * bw;
        let _ = write!(
            body,
            "<rect x=\"{:.1}\" y=\"{:.1}\" width=\"{:.1}\" height=\"{:.1}\" fill=\"#56B4E9\"/>",
            rx,
            H - PAD - bh,
            (bw - 1.0).max(0.5),
            bh
        );
        cum += c;
        let ey = H - PAD - (cum as f64 / data.len() as f64) * (H - 2.0 * PAD);
        let _ = write!(ecdf, "{:.1},{:.1} {:.1},{:.1} ", rx, ey, rx + bw, ey);
    }
    let _ = check_scene(
        title,
        VizLayerKind::Hist,
        &[d0, d1],
        &[0.0, max_c],
        unit,
        "count",
        (0.0, max_c),
        &sha,
    );
    Ok(format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 640 360\"><metadata>sha256:{}</metadata><text x=\"320\" y=\"24\" text-anchor=\"middle\">{}</text>{}<polyline points=\"{}\" fill=\"none\" stroke=\"#D55E00\" stroke-width=\"2\"/></svg>",
        sha,
        esc_xml(title),
        body,
        ecdf.trim()
    ))
}

pub fn auto_raster_bin_svg(
    title: &str,
    x: &[f64],
    y: &[f64],
    grid_n: usize,
) -> Result<String, String> {
    if x.is_empty() || x.len() != y.len() || !(8..=64).contains(&grid_n) {
        return Err("invalid cloud or grid_n".into());
    }
    if x.iter().chain(y).any(|v| !v.is_finite()) {
        return Err("non-finite point".into());
    }
    let ((x0, x1), (y0, y1)) = (bounds(x), bounds(y));
    let mut grid = vec![0usize; grid_n * grid_n];
    for (&xv, &yv) in x.iter().zip(y.iter()) {
        let gx = (((xv - x0) / (x1 - x0)) * grid_n as f64).min((grid_n - 1) as f64) as usize;
        let gy = (((yv - y0) / (y1 - y0)) * grid_n as f64).min((grid_n - 1) as f64) as usize;
        grid[gy * grid_n + gx] += 1;
    }
    let max_c = (*grid.iter().max().unwrap_or(&1)).max(1) as f64;
    let cw = (W - 2.0 * PAD) / grid_n as f64;
    let ch = (H - 2.0 * PAD) / grid_n as f64;
    let mut rects = String::new();
    for gy in 0..grid_n {
        for gx in 0..grid_n {
            let c = grid[gy * grid_n + gx];
            if c == 0 {
                continue;
            }
            let ci = ((c as f64 / max_c) * (VIRIDIS.len() - 1) as f64).round() as usize;
            let _ = write!(
                rects,
                "<rect x=\"{:.0}\" y=\"{:.0}\" width=\"{:.1}\" height=\"{:.1}\" fill=\"{}\"/>",
                PAD + gx as f64 * cw,
                H - PAD - (gy + 1) as f64 * ch,
                cw + 0.3,
                ch + 0.3,
                VIRIDIS[ci]
            );
        }
    }
    let sha = sha256_hex(format!("n={}:g={}", x.len(), grid_n).as_bytes());
    let _ = check_scene(
        title,
        VizLayerKind::RasterBin,
        &[x0, x1],
        &[y0, y1],
        "x",
        "y",
        (y0, y1),
        &sha,
    );
    Ok(format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 640 360\"><metadata>sha256:{};pts={}</metadata><text x=\"320\" y=\"24\" text-anchor=\"middle\">{}</text>{}</svg>",
        sha,
        x.len(),
        esc_xml(title),
        rects
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_cvd_contrast() {
        assert!(cvd_min_delta_e(&["#0072B2", "#E69F00", "#000000"]).unwrap() >= 10.0);
        assert!(cvd_min_delta_e(&["#CC0000", "#008000"]).unwrap() < 10.0);
        assert_eq!(cvd_min_delta_e(&["#0072B2"]).unwrap(), 100.0);
        assert!(cvd_min_delta_e(&["bad"]).is_err());
    }

    #[test]
    fn test_builders_and_60k_raster() {
        let lb = render_line_band_svg(
            "Band",
            &[0.0, 1.0, 2.0],
            &[1.0, 2.0, 1.5],
            &[0.2, 0.3, 0.1],
            "s",
            "m",
        )
        .unwrap();
        assert!(lb.contains("<polygon") && lb.contains("<polyline") && lb.contains("sha256:"));
        let he = render_hist_ecdf_svg("Dist", &[1.0, 2.0, 2.0, 3.0, 4.0], 4, "u").unwrap();
        assert!(he.contains("<rect") && he.contains("<polyline") && he.contains("sha256:"));
        let n = 60_000;
        let x: Vec<f64> = (0..n).map(|i| (i % 100) as f64).collect();
        let y: Vec<f64> = (0..n).map(|i| ((i * 7) % 100) as f64).collect();
        let rs = auto_raster_bin_svg("Cloud", &x, &y, 24).unwrap();
        assert!(rs.contains("pts=60000") && rs.len() < 50_000);
    }
}
