//! Domain Pack 4-stage monotonic hook scheduler, LawVerdict lattice, and signed waivers.
//! Pure `std`, MSRV `rustc 1.63.0`, zero external crates.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum PackStage {
    OnTypecheck = 0,
    OnIr = 1,
    OnRuntime = 2,
    OnArtifact = 3,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LawVerdict {
    Pass,
    Unknown,
    Fail,
}

impl LawVerdict {
    pub fn merge(a: Self, b: Self) -> Self {
        match (a, b) {
            (Self::Fail, _) | (_, Self::Fail) => Self::Fail,
            (Self::Unknown, _) | (_, Self::Unknown) => Self::Unknown,
            (Self::Pass, Self::Pass) => Self::Pass,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LawObligation {
    pub id: String,
    pub stage: PackStage,
    pub depends_on: Vec<String>,
    pub namespace: String,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BridgeAdapter {
    pub from_ns: String,
    pub to_ns: String,
    pub rule: String,
    pub tolerance: f64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedWaiver {
    pub law_id: String,
    pub witness_sha256: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DomainPack {
    pub id: String,
    pub sha256: String,
    pub namespace: String,
    pub obligations: Vec<LawObligation>,
}

pub struct PackScheduler;

fn is_valid_sha256_hex(s: &str) -> bool {
    s.len() == 64
        && s.bytes().all(|b| b.is_ascii_hexdigit())
        && !s.bytes().all(|b| b == b'0')
}

impl PackScheduler {
    pub fn validate_dag(packs: &[DomainPack]) -> Result<Vec<String>, String> {
        let mut nodes: BTreeMap<&str, &LawObligation> = BTreeMap::new();
        for pack in packs {
            for ob in &pack.obligations {
                if nodes.insert(ob.id.as_str(), ob).is_some() {
                    return Err(format!("duplicate obligation id: {}", ob.id));
                }
            }
        }
        let mut in_deg: BTreeMap<&str, usize> = nodes.keys().map(|&k| (k, 0)).collect();
        let mut adj: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        let mut seen_edges: BTreeSet<(&str, &str)> = BTreeSet::new();

        for (&id, &cur) in &nodes {
            for dep_id in &cur.depends_on {
                if dep_id.as_str() == id {
                    return Err(format!("self-dependency cycle on {}", id));
                }
                let dep = match nodes.get(dep_id.as_str()) {
                    Some(d) => *d,
                    None => return Err(format!("missing dependency {} for {}", dep_id, id)),
                };
                if dep.stage > cur.stage {
                    return Err(format!(
                        "stage inversion: {} ({:?}) -> {} ({:?})",
                        dep.id, dep.stage, cur.id, cur.stage
                    ));
                }
                if seen_edges.insert((dep.id.as_str(), id)) {
                    adj.entry(dep.id.as_str()).or_default().push(id);
                    if let Some(d) = in_deg.get_mut(id) {
                        *d += 1;
                    }
                }
            }
        }

        // Stage-first min-heap ensures OnTypecheck < OnIr < OnRuntime < OnArtifact even across independent roots.
        let mut heap: BinaryHeap<Reverse<(PackStage, &str)>> = BinaryHeap::new();
        for (&id, &deg) in &in_deg {
            if deg == 0 {
                heap.push(Reverse((nodes[id].stage, id)));
            }
        }

        let mut order = Vec::with_capacity(nodes.len());
        while let Some(Reverse((_, u))) = heap.pop() {
            order.push(u.to_string());
            if let Some(nexts) = adj.get(u) {
                for &v in nexts {
                    if let Some(d) = in_deg.get_mut(v) {
                        *d -= 1;
                        if *d == 0 {
                            heap.push(Reverse((nodes[v].stage, v)));
                        }
                    }
                }
            }
        }
        if order.len() != nodes.len() {
            return Err("cross-pack dependency cycle detected".to_string());
        }
        Ok(order)
    }

    pub fn evaluate_verdicts(
        results: &[(String, LawVerdict)],
        waivers: &[SignedWaiver],
    ) -> (LawVerdict, Vec<String>) {
        // Merge duplicate result IDs monotonically under Fail > Unknown > Pass first.
        let mut merged: BTreeMap<&str, LawVerdict> = BTreeMap::new();
        for (id, verdict) in results {
            let entry = merged.entry(id.as_str()).or_insert(LawVerdict::Pass);
            *entry = LawVerdict::merge(*entry, *verdict);
        }

        let mut agg = LawVerdict::Pass;
        let mut waived = Vec::new();
        for (id, verdict) in merged {
            let valid_waiver = verdict != LawVerdict::Pass
                && waivers.iter().any(|w| {
                    w.law_id.as_str() == id
                        && is_valid_sha256_hex(&w.witness_sha256)
                        && !w.reason.trim().is_empty()
                });
            if valid_waiver {
                waived.push(id.to_string());
            } else {
                agg = LawVerdict::merge(agg, verdict);
            }
        }
        (agg, waived)
    }

    pub fn builtin_packs() -> Vec<DomainPack> {
        let specs = [
            ("phys", PackStage::OnTypecheck, vec![], "dimensional_homogeneity_and_conservation"),
            ("chem", PackStage::OnIr, vec!["phys.law"], "stoichiometry_mass_charge_balance"),
            ("bio", PackStage::OnRuntime, vec!["chem.law"], "nonnegative_concentration_and_kinetics"),
            ("stats", PackStage::OnArtifact, vec!["bio.law"], "fdr_and_probability_simplex"),
        ];
        specs
            .iter()
            .map(|&(ns, stage, ref deps, desc)| {
                let hex = crate::sha256_hex(format!("pack.{}:{}", ns, desc).as_bytes());
                DomainPack {
                    id: format!("pack.{}", ns),
                    sha256: hex,
                    namespace: ns.to_string(),
                    obligations: vec![LawObligation {
                        id: format!("{}.law", ns),
                        stage,
                        depends_on: deps.iter().map(|s| s.to_string()).collect(),
                        namespace: ns.to_string(),
                        description: desc.to_string(),
                    }],
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ob(id: &str, stage: PackStage, deps: &[&str], ns: &str) -> LawObligation {
        LawObligation {
            id: id.into(),
            stage,
            depends_on: deps.iter().map(|s| (*s).into()).collect(),
            namespace: ns.into(),
            description: id.into(),
        }
    }

    fn pk(id: &str, ns: &str, obs: Vec<LawObligation>) -> DomainPack {
        DomainPack {
            id: id.into(),
            sha256: "a".repeat(64),
            namespace: ns.into(),
            obligations: obs,
        }
    }

    #[test]
    fn monotonic_stage_first_topo_sort() {
        let order = PackScheduler::validate_dag(&PackScheduler::builtin_packs()).unwrap();
        assert_eq!(order, vec!["phys.law", "chem.law", "bio.law", "stats.law"]);

        // Independent OnArtifact root "a" must still run AFTER OnTypecheck root "z"
        let packs = vec![
            pk("p1", "stats", vec![ob("a_art", PackStage::OnArtifact, &[], "stats")]),
            pk("p2", "phys", vec![ob("z_tc", PackStage::OnTypecheck, &[], "phys")]),
        ];
        assert_eq!(
            PackScheduler::validate_dag(&packs).unwrap(),
            vec!["z_tc", "a_art"]
        );
    }

    #[test]
    fn rejects_cross_pack_cycle_and_self_dep() {
        let packs = vec![
            pk("p1", "phys", vec![ob("a", PackStage::OnIr, &["b"], "phys")]),
            pk("p2", "chem", vec![ob("b", PackStage::OnIr, &["a"], "chem")]),
        ];
        assert!(PackScheduler::validate_dag(&packs).unwrap_err().contains("cycle"));

        let self_dep = vec![pk("p1", "phys", vec![ob("a", PackStage::OnIr, &["a"], "phys")])];
        assert!(PackScheduler::validate_dag(&self_dep).unwrap_err().contains("self-dependency"));
    }

    #[test]
    fn rejects_stage_inversion_and_dedups_edges() {
        let packs = vec![
            pk("p1", "phys", vec![ob("a", PackStage::OnTypecheck, &["b"], "phys")]),
            pk("p2", "chem", vec![ob("b", PackStage::OnRuntime, &[], "chem")]),
        ];
        assert!(PackScheduler::validate_dag(&packs).unwrap_err().contains("stage inversion"));

        // Duplicate dependency edge must not deadlock Kahn sort
        let dup = vec![
            pk("p1", "phys", vec![ob("a", PackStage::OnTypecheck, &[], "phys")]),
            pk("p2", "chem", vec![ob("b", PackStage::OnIr, &["a", "a"], "chem")]),
        ];
        assert_eq!(PackScheduler::validate_dag(&dup).unwrap(), vec!["a", "b"]);
    }

    #[test]
    fn lattice_and_hardened_waiver_audit() {
        let res = vec![
            ("phys.law".into(), LawVerdict::Fail),
            ("chem.law".into(), LawVerdict::Unknown),
        ];
        // All-zero digest or empty reason must be rejected
        let bad = vec![
            SignedWaiver {
                law_id: "phys.law".into(),
                witness_sha256: "0".repeat(64),
                reason: "dummy".into(),
            },
            SignedWaiver {
                law_id: "chem.law".into(),
                witness_sha256: "f".repeat(64),
                reason: "   ".into(),
            },
        ];
        assert_eq!(
            PackScheduler::evaluate_verdicts(&res, &bad),
            (LawVerdict::Fail, vec![])
        );
        let good = vec![
            SignedWaiver {
                law_id: "phys.law".into(),
                witness_sha256: "f".repeat(64),
                reason: "signed physics exemption".into(),
            },
            SignedWaiver {
                law_id: "chem.law".into(),
                witness_sha256: "e".repeat(64),
                reason: "signed chem exemption".into(),
            },
        ];
        assert_eq!(
            PackScheduler::evaluate_verdicts(&res, &good),
            (LawVerdict::Pass, vec!["chem.law".into(), "phys.law".into()])
        );
    }
}
