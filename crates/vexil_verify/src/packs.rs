//! Domain Pack 4-stage monotonic hook scheduler, LawVerdict lattice, and signed waivers.
//! Pure `std`, MSRV `rustc 1.63.0`, zero external crates.

use std::collections::{BTreeMap, VecDeque};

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

fn is_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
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
        for (&id, &cur) in &nodes {
            for dep_id in &cur.depends_on {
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
                adj.entry(dep.id.as_str()).or_default().push(id);
                if let Some(d) = in_deg.get_mut(id) {
                    *d += 1;
                }
            }
        }
        let mut q: VecDeque<&str> = in_deg
            .iter()
            .filter_map(|(&id, &d)| if d == 0 { Some(id) } else { None })
            .collect();
        let mut order = Vec::with_capacity(nodes.len());
        while let Some(u) = q.pop_front() {
            order.push(u.to_string());
            if let Some(nexts) = adj.get(u) {
                for &v in nexts {
                    if let Some(d) = in_deg.get_mut(v) {
                        *d -= 1;
                        if *d == 0 {
                            q.push_back(v);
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
        let mut agg = LawVerdict::Pass;
        let mut waived = Vec::new();
        for (id, verdict) in results {
            let valid_waiver = *verdict != LawVerdict::Pass
                && waivers
                    .iter()
                    .any(|w| &w.law_id == id && is_sha256_hex(&w.witness_sha256));
            if valid_waiver {
                waived.push(id.clone());
            } else {
                agg = LawVerdict::merge(agg, *verdict);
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
    fn monotonic_topo_sort_builtin() {
        let order = PackScheduler::validate_dag(&PackScheduler::builtin_packs()).unwrap();
        assert_eq!(order, vec!["phys.law", "chem.law", "bio.law", "stats.law"]);
    }

    #[test]
    fn rejects_cross_pack_cycle() {
        let packs = vec![
            pk("p1", "phys", vec![ob("a", PackStage::OnIr, &["b"], "phys")]),
            pk("p2", "chem", vec![ob("b", PackStage::OnIr, &["a"], "chem")]),
        ];
        assert!(PackScheduler::validate_dag(&packs).unwrap_err().contains("cycle"));
    }

    #[test]
    fn rejects_stage_inversion() {
        let packs = vec![
            pk("p1", "phys", vec![ob("a", PackStage::OnTypecheck, &["b"], "phys")]),
            pk("p2", "chem", vec![ob("b", PackStage::OnRuntime, &[], "chem")]),
        ];
        assert!(PackScheduler::validate_dag(&packs).unwrap_err().contains("stage inversion"));
    }

    #[test]
    fn lattice_and_signed_waiver_audit() {
        assert_eq!(
            LawVerdict::merge(LawVerdict::Pass, LawVerdict::Unknown),
            LawVerdict::Unknown
        );
        assert_eq!(
            LawVerdict::merge(LawVerdict::Unknown, LawVerdict::Fail),
            LawVerdict::Fail
        );
        let res = vec![
            ("phys.law".into(), LawVerdict::Fail),
            ("chem.law".into(), LawVerdict::Unknown),
        ];
        let bad = vec![SignedWaiver {
            law_id: "phys.law".into(),
            witness_sha256: "short".into(),
            reason: "x".into(),
        }];
        assert_eq!(
            PackScheduler::evaluate_verdicts(&res, &bad),
            (LawVerdict::Fail, vec![])
        );
        let good = vec![
            SignedWaiver {
                law_id: "phys.law".into(),
                witness_sha256: "f".repeat(64),
                reason: "signed".into(),
            },
            SignedWaiver {
                law_id: "chem.law".into(),
                witness_sha256: "0".repeat(64),
                reason: "signed".into(),
            },
        ];
        assert_eq!(
            PackScheduler::evaluate_verdicts(&res, &good),
            (LawVerdict::Pass, vec!["phys.law".into(), "chem.law".into()])
        );
    }
}
