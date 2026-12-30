//! Orthogonal 4-Axis Evidence Product, OpaqueAxiom attestation, and BlindHoldoutGuard.
//! Pure `std`, MSRV `rustc 1.63.0`, zero external crates.

use std::collections::{BTreeMap, BTreeSet};
use crate::{escape_json, sha256_hex};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum FormalAxis {
    None,
    Checked,
    Proven,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum NumericAxis {
    None,
    TolBanded,
    OutwardBound,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum EmpiricalAxis {
    None,
    Sampled,
    Controlled,
    Blinded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ReproAxis {
    None,
    Seeded,
    Locked,
    BitExact,
}

impl FormalAxis {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Checked => "checked",
            Self::Proven => "proven",
        }
    }
}

impl NumericAxis {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::TolBanded => "tol_banded",
            Self::OutwardBound => "outward_bound",
        }
    }
}

impl EmpiricalAxis {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Sampled => "sampled",
            Self::Controlled => "controlled",
            Self::Blinded => "blinded",
        }
    }
}

impl ReproAxis {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Seeded => "seeded",
            Self::Locked => "locked",
            Self::BitExact => "bit_exact",
        }
    }
}

fn len_prefixed_hash(parts: &[&str]) -> String {
    let mut buf = String::new();
    for p in parts {
        buf.push_str(&format!("{}:{}|", p.len(), p));
    }
    sha256_hex(buf.as_bytes())
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct OpaqueAxiom {
    pub axis: String,
    pub in_hash: String,
    pub out_hash: String,
    pub verifier_hash: String,
    pub signer_pk: Option<String>,
    pub signature_hex: Option<String>,
}

impl OpaqueAxiom {
    /// Checks structural Ed25519 attestation (trusted public key + 64-byte / 128-hex non-zero signature).
    pub fn is_attested(&self, trusted_pks: &[&str]) -> bool {
        let pk_ok = match self.signer_pk.as_deref() {
            Some(pk) => !pk.is_empty() && trusted_pks.contains(&pk),
            None => false,
        };
        let sig_ok = match self.signature_hex.as_deref() {
            Some(s) => {
                s.len() == 128
                    && s.bytes().all(|b| b.is_ascii_hexdigit())
                    && !s.bytes().all(|b| b == b'0')
            }
            None => false,
        };
        pk_ok && sig_ok
    }

    pub fn apply_cap(&self, ev: &mut Evidence, trusted_pks: &[&str]) {
        if self.is_attested(trusted_pks) {
            return;
        }
        match self.axis.as_str() {
            "formal" => ev.formal = FormalAxis::None,
            "numeric" => ev.numeric = NumericAxis::None,
            "empirical" => ev.empirical = EmpiricalAxis::None,
            "repro" => ev.repro = ReproAxis::None,
            _ => {
                ev.formal = FormalAxis::None;
                ev.numeric = NumericAxis::None;
                ev.empirical = EmpiricalAxis::None;
                ev.repro = ReproAxis::None;
            }
        }
    }

    fn to_canonical_json(&self) -> String {
        let pk = match self.signer_pk.as_deref() {
            Some(v) => format!("\"{}\"", escape_json(v)),
            None => "null".to_string(),
        };
        let sig = match self.signature_hex.as_deref() {
            Some(v) => format!("\"{}\"", escape_json(v)),
            None => "null".to_string(),
        };
        format!(
            "{{\"axis\":\"{}\",\"in_hash\":\"{}\",\"out_hash\":\"{}\",\"verifier_hash\":\"{}\",\"signer_pk\":{},\"signature_hex\":{}}}",
            escape_json(&self.axis),
            escape_json(&self.in_hash),
            escape_json(&self.out_hash),
            escape_json(&self.verifier_hash),
            pk,
            sig
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Evidence {
    pub formal: FormalAxis,
    pub numeric: NumericAxis,
    pub empirical: EmpiricalAxis,
    pub repro: ReproAxis,
    pub assumptions: BTreeSet<String>,
    pub axioms: Vec<OpaqueAxiom>,
}

impl Evidence {
    pub fn join(&self, other: &Evidence) -> Evidence {
        let mut assumptions = self.assumptions.clone();
        assumptions.extend(other.assumptions.iter().cloned());
        let mut axioms = self.axioms.clone();
        axioms.extend(other.axioms.iter().cloned());
        axioms.sort();
        axioms.dedup();
        Evidence {
            formal: self.formal.min(other.formal),
            numeric: self.numeric.min(other.numeric),
            empirical: self.empirical.min(other.empirical),
            repro: self.repro.min(other.repro),
            assumptions,
            axioms,
        }
    }

    /// Joins two Evidence products and enforces `OpaqueAxiom::apply_cap` against `trusted_pks`.
    pub fn join_attested(&self, other: &Evidence, trusted_pks: &[&str]) -> Evidence {
        let mut joined = self.join(other);
        let axs = joined.axioms.clone();
        for ax in &axs {
            ax.apply_cap(&mut joined, trusted_pks);
        }
        joined
    }

    pub fn to_canonical_json(&self) -> String {
        let assump: Vec<String> = self
            .assumptions
            .iter()
            .map(|s| format!("\"{}\"", escape_json(s)))
            .collect();
        let mut sorted_ax = self.axioms.clone();
        sorted_ax.sort();
        sorted_ax.dedup();
        let axs: Vec<String> = sorted_ax.iter().map(|a| a.to_canonical_json()).collect();
        format!(
            "{{\"formal\":\"{}\",\"numeric\":\"{}\",\"empirical\":\"{}\",\"repro\":\"{}\",\"assumptions\":[{}],\"axioms\":[{}]}}",
            self.formal.as_str(),
            self.numeric.as_str(),
            self.empirical.as_str(),
            self.repro.as_str(),
            assump.join(","),
            axs.join(",")
        )
    }

    pub fn receipt_hash(&self, ast_sha: &str, in_sha: &str, out_sha: &str) -> String {
        let canon = self.to_canonical_json();
        len_prefixed_hash(&[ast_sha, in_sha, out_sha, &canon])
    }
}

#[derive(Debug, Clone)]
struct GuardEntry {
    commit: String,
    reads: usize,
    max_reads: usize,
    active: bool,
}

#[derive(Debug, Clone, Default)]
pub struct BlindHoldoutGuard {
    default_max_reads: usize,
    entries: BTreeMap<(String, String), GuardEntry>,
}

impl BlindHoldoutGuard {
    pub fn new(default_max_reads: usize) -> Self {
        Self {
            default_max_reads,
            entries: BTreeMap::new(),
        }
    }

    fn commit_digest(pipeline: &str, params: &str, seed: &str) -> String {
        len_prefixed_hash(&[pipeline, params, seed])
    }

    pub fn commit(
        &mut self,
        dataset_sha: &str,
        signer: &str,
        pipeline: &str,
        params: &str,
        seed: &str,
    ) -> Result<String, String> {
        let key = (dataset_sha.to_string(), signer.to_string());
        if self.entries.contains_key(&key) {
            return Err("already committed".into());
        }
        let digest = Self::commit_digest(pipeline, params, seed);
        self.entries.insert(
            key,
            GuardEntry {
                commit: digest.clone(),
                reads: 0,
                max_reads: self.default_max_reads,
                active: false,
            },
        );
        Ok(digest)
    }

    pub fn release(&mut self, dataset_sha: &str, signer: &str) {
        let key = (dataset_sha.to_string(), signer.to_string());
        if let Some(entry) = self.entries.get_mut(&key) {
            entry.active = false;
        }
    }

    pub fn read(
        &mut self,
        dataset_sha: &str,
        signer: &str,
        pipeline: &str,
        params: &str,
        seed: &str,
        ev: &mut Evidence,
        negative_control_passed: bool,
    ) -> Result<(), String> {
        let key = (dataset_sha.to_string(), signer.to_string());
        let entry = match self.entries.get_mut(&key) {
            Some(e) => e,
            None => return Err("uncommitted holdout read".into()),
        };
        if entry.active {
            return Err("holdout re-entry rejected".into());
        }
        if entry.reads >= entry.max_reads {
            return Err("holdout read budget exceeded".into());
        }
        if entry.commit != Self::commit_digest(pipeline, params, seed) {
            return Err("commit digest mismatch".into());
        }
        entry.active = true;
        entry.reads += 1;
        ev.assumptions.insert("HOLDOUT_READ".into());
        if negative_control_passed && ev.empirical >= EmpiricalAxis::Controlled {
            ev.empirical = EmpiricalAxis::Blinded;
        } else {
            ev.empirical = ev.empirical.min(EmpiricalAxis::Controlled);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_ev() -> Evidence {
        Evidence {
            formal: FormalAxis::Proven,
            numeric: NumericAxis::OutwardBound,
            empirical: EmpiricalAxis::Controlled,
            repro: ReproAxis::BitExact,
            assumptions: BTreeSet::new(),
            axioms: Vec::new(),
        }
    }

    #[test]
    fn contagious_join_attested_caps_unsigned_axioms() {
        let ax = OpaqueAxiom {
            axis: "formal".into(),
            in_hash: "a".into(),
            out_hash: "b".into(),
            verifier_hash: "v".into(),
            signer_pk: None,
            signature_hex: None,
        };
        let mut e1 = base_ev();
        e1.assumptions.insert("A".into());
        e1.axioms.push(ax.clone());
        let mut e2 = base_ev();
        e2.formal = FormalAxis::Checked;
        e2.numeric = NumericAxis::TolBanded;
        e2.empirical = EmpiricalAxis::Sampled;
        e2.repro = ReproAxis::Seeded;
        e2.assumptions.insert("B".into());
        e2.axioms.push(ax);
        let j = e1.join_attested(&e2, &["pk1"]);
        assert_eq!(
            (j.formal, j.numeric, j.empirical, j.repro),
            (
                FormalAxis::None,
                NumericAxis::TolBanded,
                EmpiricalAxis::Sampled,
                ReproAxis::Seeded
            )
        );
        assert_eq!(j.assumptions.len(), 2);
        assert_eq!(j.axioms.len(), 1);
    }

    #[test]
    fn unsigned_and_malformed_opaque_axiom_caps_axis() {
        let mut ev = base_ev();
        let ax = OpaqueAxiom {
            axis: "formal".into(),
            in_hash: "a".into(),
            out_hash: "b".into(),
            verifier_hash: "v".into(),
            signer_pk: Some("pk1".into()),
            signature_hex: Some("deadbeef".into()), // too short (<128 hex)
        };
        assert!(!ax.is_attested(&["pk1"]));
        ax.apply_cap(&mut ev, &["pk1"]);
        assert_eq!(ev.formal, FormalAxis::None);

        let all_zero = OpaqueAxiom {
            signature_hex: Some("0".repeat(128)),
            ..ax.clone()
        };
        assert!(!all_zero.is_attested(&["pk1"]));

        let signed = OpaqueAxiom {
            signature_hex: Some("a".repeat(128)),
            ..ax
        };
        assert!(signed.is_attested(&["pk1"]));
        assert!(!signed.is_attested(&["pk2"]));
    }

    #[test]
    fn blind_holdout_no_inflation_and_reentry_guard() {
        let mut g = BlindHoldoutGuard::new(2);
        let mut ev_low = base_ev();
        ev_low.empirical = EmpiricalAxis::Sampled;
        assert!(g.read("ds", "s1", "p", "x", "0", &mut ev_low, true).is_err());
        assert!(g.commit("ds", "s1", "p", "x", "0").is_ok());
        // Sampled must NOT inflate to Blinded even if negative_control_passed is true
        assert!(g.read("ds", "s1", "p", "x", "0", &mut ev_low, true).is_ok());
        assert!(ev_low.assumptions.contains("HOLDOUT_READ"));
        assert_eq!(ev_low.empirical, EmpiricalAxis::Sampled);
        // Active re-entry rejected
        assert!(g.read("ds", "s1", "p", "x", "0", &mut ev_low, true).is_err());
        // Release allows 2nd read up to max_reads=2, then 3rd fails
        g.release("ds", "s1");
        let mut ev_ctrl = base_ev();
        assert!(g.read("ds", "s1", "p", "x", "0", &mut ev_ctrl, true).is_ok());
        assert_eq!(ev_ctrl.empirical, EmpiricalAxis::Blinded);
        g.release("ds", "s1");
        assert!(g.read("ds", "s1", "p", "x", "0", &mut ev_ctrl, true).is_err());
    }

    #[test]
    fn length_prefixed_receipt_hash_collision_free() {
        let e = base_ev();
        let h1 = e.receipt_hash("a|b", "c", "d");
        let h2 = e.receipt_hash("a", "b|c", "d");
        assert_ne!(h1, h2);
        assert_eq!(h1.len(), 64);
    }
}
