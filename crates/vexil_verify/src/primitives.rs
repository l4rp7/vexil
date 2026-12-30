//! Vexil v4 batch-hoisted scientific primitives (`Unit`, `AxisMeta`, `TypedGraph`, `OntologyTag`)
//! and cross-process `VxlDesc` ABI with 4-byte BE framing. Pure `std`, zero `unsafe`, MSRV 1.63.0.

use std::collections::VecDeque;

const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Unit {
    pub exp: [i8; 7], // [m, kg, s, A, K, mol, cd]
    pub scale: f64,
    pub offset: f64,
}

impl Unit {
    const fn si(exp: [i8; 7], scale: f64, offset: f64) -> Self {
        Self { exp, scale, offset }
    }
    pub const fn dimensionless() -> Self { Self::si([0; 7], 1.0, 0.0) }
    pub const fn meter() -> Self { Self::si([1, 0, 0, 0, 0, 0, 0], 1.0, 0.0) }
    pub const fn km() -> Self { Self::si([1, 0, 0, 0, 0, 0, 0], 1e3, 0.0) }
    pub const fn cm() -> Self { Self::si([1, 0, 0, 0, 0, 0, 0], 1e-2, 0.0) }
    pub const fn kilogram() -> Self { Self::si([0, 1, 0, 0, 0, 0, 0], 1.0, 0.0) }
    pub const fn second() -> Self { Self::si([0, 0, 1, 0, 0, 0, 0], 1.0, 0.0) }
    pub const fn ms() -> Self { Self::si([0, 0, 1, 0, 0, 0, 0], 1e-3, 0.0) }
    pub const fn kelvin() -> Self { Self::si([0, 0, 0, 0, 1, 0, 0], 1.0, 0.0) }
    pub const fn celsius() -> Self { Self::si([0, 0, 0, 0, 1, 0, 0], 1.0, 273.15) }
    pub const fn joule() -> Self { Self::si([2, 1, -2, 0, 0, 0, 0], 1.0, 0.0) }
    pub const fn ev() -> Self { Self::si([2, 1, -2, 0, 0, 0, 0], 1.602_176_634e-19, 0.0) }
    pub const fn newton() -> Self { Self::si([1, 1, -2, 0, 0, 0, 0], 1.0, 0.0) }
    pub const fn pascal() -> Self { Self::si([-1, 1, -2, 0, 0, 0, 0], 1.0, 0.0) }

    pub fn is_compatible(&self, rhs: &Unit) -> bool {
        self.exp == rhs.exp
    }

    fn combine(&self, rhs: &Unit, mul: bool) -> Result<Unit, String> {
        if self.offset != 0.0 || rhs.offset != 0.0 {
            return Err("affine unit algebra disallowed".into());
        }
        if !self.scale.is_finite()
            || self.scale <= 0.0
            || !rhs.scale.is_finite()
            || rhs.scale <= 0.0
        {
            return Err("invalid unit scale".into());
        }
        let mut exp = [0i8; 7];
        for i in 0..7 {
            let v = if mul {
                self.exp[i].checked_add(rhs.exp[i])
            } else {
                self.exp[i].checked_sub(rhs.exp[i])
            };
            exp[i] = match v {
                Some(x) => x,
                None => return Err("dimension exponent overflow".into()),
            };
        }
        let scale = if mul {
            self.scale * rhs.scale
        } else {
            self.scale / rhs.scale
        };
        if !scale.is_finite() || scale <= 0.0 {
            return Err("scale overflow".into());
        }
        Ok(Unit {
            exp,
            scale,
            offset: 0.0,
        })
    }

    pub fn mul(&self, rhs: &Unit) -> Result<Unit, String> {
        self.combine(rhs, true)
    }

    pub fn div(&self, rhs: &Unit) -> Result<Unit, String> {
        self.combine(rhs, false)
    }

    pub fn convert(val: f64, from: &Unit, to: &Unit) -> Result<f64, String> {
        if !val.is_finite() {
            return Err("non-finite value".into());
        }
        if !from.is_compatible(to) {
            return Err("incompatible units".into());
        }
        if !from.scale.is_finite()
            || from.scale <= 0.0
            || !to.scale.is_finite()
            || to.scale <= 0.0
        {
            return Err("invalid unit scale".into());
        }
        let out = ((val * from.scale) + from.offset - to.offset) / to.scale;
        if !out.is_finite() {
            return Err("conversion overflow".into());
        }
        Ok(out)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AxisKind {
    Time,
    Crs,
    Ensemble,
    Strand,
}

impl AxisKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Time => "time",
            Self::Crs => "crs",
            Self::Ensemble => "ensemble",
            Self::Strand => "strand",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct AxisMeta {
    pub kind: AxisKind,
    pub ref_id: String,
    pub coords: Vec<f64>,
}

#[derive(Debug, Clone)]
pub struct TypedGraph {
    pub num_nodes: usize,
    pub row_ptr: Vec<usize>,
    pub col_idx: Vec<usize>,
    pub weights: Vec<f64>,
    pub unit: Unit,
}

impl TypedGraph {
    pub fn validate(&self) -> Result<(), String> {
        if self.row_ptr.len() != self.num_nodes + 1 {
            return Err("row_ptr len mismatch".into());
        }
        if self.row_ptr[0] != 0 {
            return Err("row_ptr[0] != 0".into());
        }
        if self.col_idx.len() != self.weights.len() {
            return Err("col_idx/weights len mismatch".into());
        }
        for i in 0..self.num_nodes {
            if self.row_ptr[i] > self.row_ptr[i + 1] {
                return Err("row_ptr not monotonic".into());
            }
        }
        if self.row_ptr[self.num_nodes] != self.col_idx.len() {
            return Err("row_ptr end mismatch".into());
        }
        if self.col_idx.iter().any(|&c| c >= self.num_nodes) {
            return Err("col_idx out of bounds".into());
        }
        if self.weights.iter().any(|w| !w.is_finite()) {
            return Err("non-finite weight".into());
        }
        Ok(())
    }

    pub fn neighbors(&self, u: usize) -> Option<(&[usize], &[f64])> {
        if u >= self.num_nodes {
            return None;
        }
        let s = *self.row_ptr.get(u)?;
        let e = *self.row_ptr.get(u + 1)?;
        Some((self.col_idx.get(s..e)?, self.weights.get(s..e)?))
    }

    pub fn bfs_distances(&self, src: usize) -> Result<Vec<Option<usize>>, String> {
        self.validate()?;
        if src >= self.num_nodes {
            return Err("source out of bounds".into());
        }
        let mut dist = vec![None; self.num_nodes];
        dist[src] = Some(0);
        let mut q = VecDeque::new();
        q.push_back(src);
        while let Some(u) = q.pop_front() {
            let d = dist[u].unwrap_or(0);
            if let Some((nbrs, _)) = self.neighbors(u) {
                for &v in nbrs {
                    if dist[v].is_none() {
                        dist[v] = Some(d + 1);
                        q.push_back(v);
                    }
                }
            }
        }
        Ok(dist)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OntologyTag {
    pub ns: String,
    pub term: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct VxlDesc {
    pub schema_ver: u32,
    pub dtype: String,
    pub shape: Vec<usize>,
    pub byte_len: usize,
    pub unit: Unit,
    pub axes: Vec<AxisMeta>,
    pub tags: Vec<OntologyTag>,
    pub data_sha256: String,
    pub lease_id: String,
}

fn esc_json(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            '\u{08}' => o.push_str("\\b"),
            '\u{0c}' => o.push_str("\\f"),
            c if (c as u32) < 0x20 => { o.push_str(&format!("\\u{:04x}", c as u32)); }
            c => o.push(c),
        }
    }
    o
}

impl VxlDesc {
    pub fn to_canonical_json(&self) -> String {
        let shape: Vec<String> = self.shape.iter().map(|d| d.to_string()).collect();
        let exp: Vec<String> = self.unit.exp.iter().map(|e| e.to_string()).collect();
        let axes: Vec<String> = self
            .axes
            .iter()
            .map(|a| {
                let cs: Vec<String> = a.coords.iter().map(|c| format!("{}", c)).collect();
                format!(
                    "{{\"kind\":\"{}\",\"ref_id\":\"{}\",\"coords\":[{}]}}",
                    a.kind.as_str(),
                    esc_json(&a.ref_id),
                    cs.join(",")
                )
            })
            .collect();
        let tags: Vec<String> = self
            .tags
            .iter()
            .map(|t| {
                format!(
                    "{{\"ns\":\"{}\",\"term\":\"{}\"}}",
                    esc_json(&t.ns),
                    esc_json(&t.term)
                )
            })
            .collect();
        format!(
            "{{\"schema_ver\":{},\"dtype\":\"{}\",\"shape\":[{}],\"byte_len\":{},\"unit\":{{\"exp\":[{}],\"scale\":{},\"offset\":{}}},\"axes\":[{}],\"tags\":[{}],\"data_sha256\":\"{}\",\"lease_id\":\"{}\"}}",
            self.schema_ver,
            esc_json(&self.dtype),
            shape.join(","),
            self.byte_len,
            exp.join(","),
            self.unit.scale,
            self.unit.offset,
            axes.join(","),
            tags.join(","),
            esc_json(&self.data_sha256),
            esc_json(&self.lease_id)
        )
    }

    pub fn frame_encode(&self) -> Result<Vec<u8>, String> {
        let payload = self.to_canonical_json().into_bytes();
        if payload.len() > MAX_FRAME_BYTES {
            return Err("frame exceeds 16 MB cap".into());
        }
        let len = (payload.len() as u32).to_be_bytes();
        let mut out = Vec::with_capacity(4 + payload.len());
        out.extend_from_slice(&len);
        out.extend_from_slice(&payload);
        Ok(out)
    }

    pub fn frame_decode_len(header: &[u8]) -> Result<usize, String> {
        if header.len() < 4 {
            return Err("header too short".into());
        }
        let len = u32::from_be_bytes([header[0], header[1], header[2], header[3]]) as usize;
        if len > MAX_FRAME_BYTES {
            return Err("frame exceeds 16 MB cap".into());
        }
        Ok(len)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unit_algebra_and_affine_reject() {
        let f = Unit::kilogram()
            .mul(&Unit::meter())
            .unwrap()
            .div(&Unit::second().mul(&Unit::second()).unwrap())
            .unwrap();
        assert!(f.is_compatible(&Unit::newton()));
        assert!(Unit::celsius().mul(&Unit::meter()).is_err());
        let big = Unit {
            exp: [120, 0, 0, 0, 0, 0, 0],
            scale: 1.0,
            offset: 0.0,
        };
        assert!(big.mul(&big).is_err());
    }

    #[test]
    fn unit_conversions_k_c_and_ev_j() {
        let k = Unit::convert(0.0, &Unit::celsius(), &Unit::kelvin()).unwrap();
        assert!((k - 273.15).abs() < 1e-12);
        let c = Unit::convert(373.15, &Unit::kelvin(), &Unit::celsius()).unwrap();
        assert!((c - 100.0).abs() < 1e-12);
        let j = Unit::convert(1.0, &Unit::ev(), &Unit::joule()).unwrap();
        assert!((j - 1.602_176_634e-19).abs() < 1e-30);
        assert!(Unit::convert(f64::NAN, &Unit::meter(), &Unit::km()).is_err());
    }

    #[test]
    fn typed_graph_csr_and_bfs() {
        let g = TypedGraph {
            num_nodes: 3,
            row_ptr: vec![0, 1, 2, 2],
            col_idx: vec![1, 2],
            weights: vec![1.0, 2.0],
            unit: Unit::meter(),
        };
        assert!(g.validate().is_ok());
        assert_eq!(g.bfs_distances(0).unwrap(), vec![Some(0), Some(1), Some(2)]);
        let bad = TypedGraph {
            weights: vec![f64::NAN, 1.0],
            ..g
        };
        assert!(bad.validate().is_err());
    }

    #[test]
    fn vxl_desc_frame_roundtrip_and_cap() {
        let d = VxlDesc {
            schema_ver: 4,
            dtype: "f64".into(),
            shape: vec![2, 3],
            byte_len: 48,
            unit: Unit::pascal(),
            axes: vec![AxisMeta {
                kind: AxisKind::Time,
                ref_id: "utc".into(),
                coords: vec![0.0, 1.0],
            }],
            tags: vec![OntologyTag {
                ns: "qudt".into(),
                term: "PA".into(),
            }],
            data_sha256: "abc".into(),
            lease_id: "l1".into(),
        };
        let buf = d.frame_encode().unwrap();
        assert_eq!(VxlDesc::frame_decode_len(&buf[..4]).unwrap(), buf.len() - 4);
        assert!(VxlDesc::frame_decode_len(&[0x01, 0x00, 0x00, 0x01]).is_err());
    }
}
