-- Auto-generated Lean 4 cross-check from Vexil-Science vexil-kernel-1.0
-- Witness SHA-256: 86ef1f439e1b792609346a14d96c4e6f6532768f32a58c855e662c23578355ce

namespace VexilScienceProof

theorem active_power_balance_mW_s1 : ((1 : Int) * (800000 : Int)) + ((1 : Int) * (0 : Int)) + ((1 : Int) * (-800000 : Int)) = 0 := by decide

-- [lyapunov_kuramoto_4d] LyapunovContractionWitness: n=4: ||LL^T-P||_F<=3.23e-15, ||A^TP+PA+Q||_F<=1.15e-14, lmin(P)>=0.6217, lmax(P)<=4.5003, r_e=1.3874e-2, r_box=2.5759e-3
-- [thermal_existence_margin] IntervalEnclosureWitness: Outward-rounded interval enclosure certified: [1.759661e0, 3.200000e0] subset [1.750000e0, 3.300000e0]

end VexilScienceProof
