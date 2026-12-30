//! Declarative `vexil-viz-ir` v1 scenegraph, <100-token pre-pixel manifest verifier,
//! and zero-dependency SVG emitter with embedded SHA-256 provenance.

use std::fmt::Write;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VizScale {
    Linear,
    Log,
    Symlog,
}

#[derive(Debug, Clone)]
pub struct VizAxis {
    pub label: String,
    pub unit: String,
    pub scale: VizScale,
    pub domain: (f64, f64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VizLayerKind {
    Scatter,
    Line,
    Bar,
    Hist,
    Ribbon,
    RasterBin,
}

#[derive(Debug, Clone)]
pub struct VizLayer {
    pub name: String,
    pub kind: VizLayerKind,
    pub x: Vec<f64>,
    pub y: Vec<f64>,
    pub y_err: Vec<f64>,
    pub x_unit: String,
    pub y_unit: String,
    pub color_hex: String,
    pub alpha: f64,
}

#[derive(Debug, Clone)]
pub struct VizScene {
    pub title: String,
    pub width: u32,
    pub height: u32,
    pub x_axis: VizAxis,
    pub y_axis: VizAxis,
    pub colormap: String,
    pub facet_sync: bool,
    pub layers: Vec<VizLayer>,
    pub data_sha256: String,
    pub code_sha256: String,
}

#[derive(Debug, Clone)]
pub struct PrePixelManifest {
    pub unit_ok: bool,
    pub log_safe: bool,
    pub bar_zero: bool,
    pub cmap_mono: bool,
    pub finite_ok: bool,
    pub oob_pts: usize,
    pub occ_max: f64,
    pub overplot_flag: bool,
    pub overlaps: usize,
    pub auto_raster_triggered: bool,
    pub sha: String,
}

impl PrePixelManifest {
    pub fn to_compact_json(&self) -> String {
        format!(
            "{{\"stage\":\"ir\",\"unit_ok\":{},\"log_safe\":{},\"bar_zero\":{},\"cmap_mono\":{},\"finite_ok\":{},\"oob_pts\":{},\"occ_max\":{:.3},\"overplot\":{},\"overlaps\":{},\"auto_raster\":{},\"sha\":\"{}\"}}",
            self.unit_ok,
            self.log_safe,
            self.bar_zero,
            self.cmap_mono,
            self.finite_ok,
            self.oob_pts,
            self.occ_max,
            self.overplot_flag,
            self.overlaps,
            self.auto_raster_triggered,
            self.sha
        )
    }
}

fn is_valid_hex_color(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.first() != Some(&b'#') {
        return false;
    }
    let hex = &bytes[1..];
    (hex.len() == 3 || hex.len() == 6 || hex.len() == 8)
        && hex.iter().all(|b| b.is_ascii_hexdigit())
}

fn map_val(v: f64, s: VizScale) -> f64 {
    if !v.is_finite() {
        return f64::NAN;
    }
    match s {
        VizScale::Linear => v,
        VizScale::Log => {
            if v <= 0.0 {
                f64::NAN
            } else {
                v.ln()
            }
        }
        VizScale::Symlog => v.signum() * (1.0 + v.abs()).ln(),
    }
}

fn norm(v: f64, ax: &VizAxis) -> f64 {
    let (a, b) = (map_val(ax.domain.0, ax.scale), map_val(ax.domain.1, ax.scale));
    let mv = map_val(v, ax.scale);
    if !a.is_finite() || !b.is_finite() || !mv.is_finite() {
        return f64::NAN;
    }
    let span = b - a;
    if span.abs() < 1e-12 {
        0.0
    } else {
        (mv - a) / span
    }
}

fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

fn aabb_hit(a: (f64, f64, f64, f64), b: (f64, f64, f64, f64)) -> bool {
    a.0 < b.2 && a.2 > b.0 && a.1 < b.3 && a.3 > b.1
}

pub fn verify_scene(scene: &VizScene) -> PrePixelManifest {
    let (mut unit_ok, mut log_safe, mut bar_zero, mut finite_ok) = (true, true, true, true);
    let (mut oob_pts, mut total_pts) = (0usize, 0usize);
    let mut solid_alpha = false;
    let mut grid = [0u32; 64 * 64];

    let cmap = scene.colormap.to_ascii_lowercase();
    let cmap_mono = cmap != "jet" && cmap != "rainbow" && cmap != "hsv";

    if !scene.x_axis.domain.0.is_finite()
        || !scene.x_axis.domain.1.is_finite()
        || !scene.y_axis.domain.0.is_finite()
        || !scene.y_axis.domain.1.is_finite()
    {
        finite_ok = false;
        log_safe = false;
    }

    let (ylo, yhi) = (
        scene.y_axis.domain.0.min(scene.y_axis.domain.1),
        scene.y_axis.domain.0.max(scene.y_axis.domain.1),
    );
    if (scene.x_axis.scale == VizScale::Log
        && (!(scene.x_axis.domain.0 > 0.0) || !(scene.x_axis.domain.1 > 0.0)))
        || (scene.y_axis.scale == VizScale::Log
            && (!(scene.y_axis.domain.0 > 0.0) || !(scene.y_axis.domain.1 > 0.0)))
    {
        log_safe = false;
    }

    for l in &scene.layers {
        if l.x_unit != scene.x_axis.unit || l.y_unit != scene.y_axis.unit {
            unit_ok = false;
        }
        if l.kind == VizLayerKind::Bar && !(ylo <= 0.0 && yhi >= 0.0) {
            bar_zero = false;
        }
        if !l.alpha.is_finite() {
            finite_ok = false;
        } else if l.alpha.clamp(0.0, 1.0) >= 0.8 {
            solid_alpha = true;
        }
        let n = l.x.len().min(l.y.len());
        total_pts += n;
        for i in 0..n {
            let (xv, yv) = (l.x[i], l.y[i]);
            let err = l.y_err.get(i).copied().unwrap_or(0.0);
            if !xv.is_finite() || !yv.is_finite() || !err.is_finite() || err < 0.0 {
                finite_ok = false;
                log_safe = false;
                oob_pts += 1;
                continue;
            }
            if (scene.x_axis.scale == VizScale::Log && !(xv > 0.0))
                || (scene.y_axis.scale == VizScale::Log
                    && (!(yv > 0.0) || (err > 0.0 && !(yv - err > 0.0))))
            {
                log_safe = false;
            }
            let (nx, ny) = (norm(xv, &scene.x_axis), norm(yv, &scene.y_axis));
            if !nx.is_finite()
                || !ny.is_finite()
                || !(0.0..=1.0).contains(&nx)
                || !(0.0..=1.0).contains(&ny)
            {
                oob_pts += 1;
            } else {
                let gx = ((nx * 63.0) as usize).min(63);
                let gy = ((ny * 63.0) as usize).min(63);
                grid[gy * 64 + gx] += 1;
            }
        }
    }

    let max_cell = *grid.iter().max().unwrap_or(&0) as f64;
    let occ_max = if total_pts > 0 {
        max_cell / total_pts as f64
    } else {
        0.0
    };
    let overplot_flag = occ_max > 0.25 && solid_alpha;
    let (w, h) = (scene.width as f64, scene.height as f64);
    let boxes = [
        (60.0, 6.0, (w - 20.0).max(60.0), 30.0),
        (60.0, (h - 28.0).max(30.0), (w - 20.0).max(60.0), (h - 6.0).max(31.0)),
        (4.0, 40.0, 26.0, (h - 50.0).max(40.0)),
        (
            (w - 110.0).max(26.0),
            40.0,
            (w - 16.0).max(27.0),
            40.0 + (scene.layers.len() as f64) * 16.0,
        ),
    ];
    let mut overlaps = 0usize;
    for i in 0..boxes.len() {
        for j in (i + 1)..boxes.len() {
            if aabb_hit(boxes[i], boxes[j]) {
                overlaps += 1;
            }
        }
    }

    let digest_in = format!(
        "{}|{}|{}|{}|{}|{}|{}|{}",
        scene.data_sha256,
        scene.code_sha256,
        unit_ok,
        log_safe,
        bar_zero,
        cmap_mono,
        finite_ok,
        total_pts
    );
    let sha = crate::sha256_hex(digest_in.as_bytes());
    PrePixelManifest {
        unit_ok,
        log_safe,
        bar_zero,
        cmap_mono,
        finite_ok,
        oob_pts,
        occ_max,
        overplot_flag,
        overlaps,
        auto_raster_triggered: total_pts > 50_000,
        sha,
    }
}

pub fn render_svg(scene: &VizScene) -> Result<String, String> {
    if scene.width < 120 || scene.height < 80 {
        return Err("canvas too small (min 120x80)".to_string());
    }
    for l in &scene.layers {
        if l.x.len() != l.y.len() {
            return Err(format!("layer `{}` x/y length mismatch", l.name));
        }
        if !is_valid_hex_color(&l.color_hex) {
            return Err(format!("invalid hex color `{}`", l.color_hex));
        }
    }
    let m = verify_scene(scene);
    if !m.finite_ok {
        return Err("non-finite value in scene".to_string());
    }
    if !m.unit_ok {
        return Err("unit mismatch".to_string());
    }
    if !m.log_safe {
        return Err("non-positive value on log scale".to_string());
    }
    if !m.bar_zero {
        return Err("bar axis must include zero".to_string());
    }
    if !m.cmap_mono {
        return Err("non-perceptual colormap".to_string());
    }

    let (w, h) = (scene.width as f64, scene.height as f64);
    let (pl, pt, pr, pb) = (64.0, 40.0, w - 24.0, h - 48.0);
    let (pw, ph) = ((pr - pl).max(1.0), (pb - pt).max(1.0));
    let mut s = String::new();
    let _ = writeln!(
        s,
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{}\" height=\"{}\">",
        scene.width, scene.height
    );
    let _ = writeln!(
        s,
        "<metadata>data_sha256={} code_sha256={} ir_sha={}</metadata>",
        esc(&scene.data_sha256),
        esc(&scene.code_sha256),
        esc(&m.sha)
    );
    let _ = writeln!(s, "<rect width=\"100%\" height=\"100%\" fill=\"#fff\"/>");
    let _ = writeln!(
        s,
        "<text x=\"{:.1}\" y=\"24\" text-anchor=\"middle\" font-size=\"14\">{}</text>",
        (pl + pr) * 0.5,
        esc(&scene.title)
    );

    for t in 0..=4 {
        let f = t as f64 * 0.25;
        let gx = pl + f * pw;
        let gy = pb - f * ph;
        let _ = writeln!(
            s,
            "<line x1=\"{:.1}\" y1=\"{:.1}\" x2=\"{:.1}\" y2=\"{:.1}\" stroke=\"#e5e7eb\"/>",
            gx, pt, gx, pb
        );
        let _ = writeln!(
            s,
            "<line x1=\"{:.1}\" y1=\"{:.1}\" x2=\"{:.1}\" y2=\"{:.1}\" stroke=\"#e5e7eb\"/>",
            pl, gy, pr, gy
        );
    }
    let _ = writeln!(
        s,
        "<line x1=\"{:.1}\" y1=\"{:.1}\" x2=\"{:.1}\" y2=\"{:.1}\" stroke=\"#111\"/>",
        pl, pb, pr, pb
    );
    let _ = writeln!(
        s,
        "<line x1=\"{:.1}\" y1=\"{:.1}\" x2=\"{:.1}\" y2=\"{:.1}\" stroke=\"#111\"/>",
        pl, pt, pl, pb
    );
    let _ = writeln!(
        s,
        "<text x=\"{:.1}\" y=\"{:.1}\" text-anchor=\"middle\" font-size=\"11\">{} [{}]</text>",
        (pl + pr) * 0.5,
        h - 12.0,
        esc(&scene.x_axis.label),
        esc(&scene.x_axis.unit)
    );
    let _ = writeln!(
        s,
        "<text x=\"16\" y=\"{:.1}\" text-anchor=\"middle\" font-size=\"11\" transform=\"rotate(-90 16 {:.1})\">{} [{}]</text>",
        (pt + pb) * 0.5,
        (pt + pb) * 0.5,
        esc(&scene.y_axis.label),
        esc(&scene.y_axis.unit)
    );

    for l in &scene.layers {
        let n = l.x.len();
        let col = esc(&l.color_hex);
        let alpha = l.alpha.clamp(0.0, 1.0);
        if l.kind == VizLayerKind::Line || l.kind == VizLayerKind::Ribbon {
            let mut pts = String::new();
            for i in 0..n {
                let px = pl + norm(l.x[i], &scene.x_axis) * pw;
                let py = pb - norm(l.y[i], &scene.y_axis) * ph;
                let _ = write!(pts, "{:.1},{:.1} ", px, py);
            }
            let _ = writeln!(
                s,
                "<polyline fill=\"none\" stroke=\"{}\" stroke-opacity=\"{:.2}\" points=\"{}\"/>",
                col,
                alpha,
                pts.trim()
            );
        }
        let bar_y0 = if l.kind == VizLayerKind::Bar {
            pb - norm(0.0, &scene.y_axis) * ph
        } else {
            0.0
        };
        for i in 0..n {
            let px = pl + norm(l.x[i], &scene.x_axis) * pw;
            let py = pb - norm(l.y[i], &scene.y_axis) * ph;
            let err = l.y_err.get(i).copied().unwrap_or(0.0);
            if err > 0.0 {
                let e1 = pb - norm(l.y[i] - err, &scene.y_axis) * ph;
                let e2 = pb - norm(l.y[i] + err, &scene.y_axis) * ph;
                let _ = writeln!(
                    s,
                    "<line x1=\"{:.1}\" y1=\"{:.1}\" x2=\"{:.1}\" y2=\"{:.1}\" stroke=\"{}\"/>",
                    px, e1, px, e2, col
                );
            }
            if l.kind == VizLayerKind::Bar {
                let top = py.min(bar_y0);
                let bh = (py - bar_y0).abs();
                let _ = writeln!(
                    s,
                    "<rect x=\"{:.1}\" y=\"{:.1}\" width=\"8\" height=\"{:.1}\" fill=\"{}\" fill-opacity=\"{:.2}\"/>",
                    px - 4.0,
                    top,
                    bh,
                    col,
                    alpha
                );
            } else if l.kind != VizLayerKind::Line {
                let _ = writeln!(
                    s,
                    "<circle cx=\"{:.1}\" cy=\"{:.1}\" r=\"3\" fill=\"{}\" fill-opacity=\"{:.2}\"/>",
                    px, py, col, alpha
                );
            }
        }
    }
    let _ = writeln!(s, "</svg>");
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_scene(
        kind: VizLayerKind,
        y_scale: VizScale,
        y_dom: (f64, f64),
        ys: Vec<f64>,
        cmap: &str,
    ) -> VizScene {
        VizScene {
            title: "Test".to_string(),
            width: 400,
            height: 300,
            x_axis: VizAxis {
                label: "t".to_string(),
                unit: "s".to_string(),
                scale: VizScale::Linear,
                domain: (0.0, 2.0),
            },
            y_axis: VizAxis {
                label: "v".to_string(),
                unit: "m/s".to_string(),
                scale: y_scale,
                domain: y_dom,
            },
            colormap: cmap.to_string(),
            facet_sync: false,
            layers: vec![VizLayer {
                name: "l1".to_string(),
                kind,
                x: vec![0.0, 1.0, 2.0],
                y: ys,
                y_err: vec![0.1, 0.2, 0.1],
                x_unit: "s".to_string(),
                y_unit: "m/s".to_string(),
                color_hex: "#2563eb".to_string(),
                alpha: 0.9,
            }],
            data_sha256: "dsha".to_string(),
            code_sha256: "csha".to_string(),
        }
    }

    #[test]
    fn valid_scatter_line_svg() {
        let mut s = base_scene(
            VizLayerKind::Scatter,
            VizScale::Linear,
            (0.0, 10.0),
            vec![1.0, 4.0, 8.0],
            "viridis",
        );
        let mut ln = s.layers[0].clone();
        ln.kind = VizLayerKind::Line;
        s.layers.push(ln);
        let m = verify_scene(&s);
        assert!(m.unit_ok && m.log_safe && m.bar_zero && m.cmap_mono && m.finite_ok);
        let svg = render_svg(&s).unwrap();
        assert!(
            svg.contains("<polyline")
                && svg.contains("<circle")
                && svg.contains("<metadata>")
                && svg.contains("[m/s]")
        );
    }

    #[test]
    fn rejects_truncated_bar_axis() {
        let s = base_scene(
            VizLayerKind::Bar,
            VizScale::Linear,
            (10.0, 100.0),
            vec![20.0, 40.0, 60.0],
            "viridis",
        );
        assert!(!verify_scene(&s).bar_zero);
        assert!(render_svg(&s).is_err());
    }

    #[test]
    fn rejects_jet_colormap() {
        let s = base_scene(
            VizLayerKind::Scatter,
            VizScale::Linear,
            (0.0, 10.0),
            vec![1.0, 2.0, 3.0],
            "jet",
        );
        assert!(!verify_scene(&s).cmap_mono);
        assert!(render_svg(&s).is_err());
    }

    #[test]
    fn rejects_log_zero_nan_and_bad_color() {
        let s = base_scene(
            VizLayerKind::Scatter,
            VizScale::Log,
            (1.0, 10.0),
            vec![0.0, 2.0, 5.0],
            "viridis",
        );
        assert!(!verify_scene(&s).log_safe);
        assert!(render_svg(&s).is_err());

        let s_nan = base_scene(
            VizLayerKind::Scatter,
            VizScale::Log,
            (1.0, 10.0),
            vec![f64::NAN, 2.0, 5.0],
            "viridis",
        );
        assert!(!verify_scene(&s_nan).finite_ok);
        assert!(render_svg(&s_nan).is_err());

        let mut s_col = base_scene(
            VizLayerKind::Scatter,
            VizScale::Linear,
            (0.0, 10.0),
            vec![1.0, 2.0, 3.0],
            "viridis",
        );
        s_col.layers[0].color_hex = "url(#evil)".to_string();
        assert!(render_svg(&s_col).is_err());
    }
}
