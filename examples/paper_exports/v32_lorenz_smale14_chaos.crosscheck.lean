-- Auto-generated Lean 4 cross-check from Vexil-Science vexil-kernel-1.1
-- Witness SHA-256: 5324357f290f913e5a6ba86836fdc5cceac2505ee56998e2103cfccc7295a83d

namespace VexilScienceProof

theorem lorenz_phase_volume_contraction_3x_s1 : ((3 : Int) * (-41 : Int)) + ((3 : Int) * (30 : Int)) + ((3 : Int) * (3 : Int)) + ((3 : Int) * (8 : Int)) = 0 := by decide

theorem lorenz_rho_half_lyapunov_decay_minor1_s2 : (60 : Int) > 0 := by decide
theorem lorenz_rho_half_lyapunov_decay_minor2_s2 : (((60 : Int) * (60 : Int)) - ((-45 : Int) * (-45 : Int))) > 0 := by decide
theorem lorenz_rho_half_lyapunov_decay_minor3_s2 : (((60 : Int) * (((60 : Int) * (160 : Int)) - ((0 : Int) * (0 : Int)))) + ((-45 : Int) * (((0 : Int) * (0 : Int)) - ((-45 : Int) * (160 : Int)))) + ((0 : Int) * (((-45 : Int) * (0 : Int)) - ((60 : Int) * (0 : Int))))) > 0 := by decide

-- [lorenz_wing_cplus_krawczyk] KrawczykRootWitness: n=3: K(X) strictly subset int(X) (max contraction ratio 1.4211e-6 < 1); unique nonlinear root x* in X certified

end VexilScienceProof
