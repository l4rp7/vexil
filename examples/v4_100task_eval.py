#!/usr/bin/env python3
"""Vexil v4 100-task live benchmark: Arm C (`vexil sci-exec`) vs Arm B+ (`python3 -c`).

Requirements:
  - 70 valid scientific tasks across 8 domains (stats, physics, chem, bio, signal, climate, materials, viz).
  - 30 domain traps (must fail with a domain error, NOT `unknown tool`).
  - Live execution of `/tmp/vexil_v3_target/release/vexil sci-exec` and `python3 -c`.
  - Token counting via `o200k_base` (with `char/4` fallback).
  - Paired bootstrap (B=2000, seed=42) 95% CI.
"""
from __future__ import annotations

import json
import os
import random
import subprocess
import sys
from typing import Any

VEXIL_BIN = os.environ.get("VEXIL_BIN", "/tmp/vexil_v3_target/release/vexil")
TIMEOUT_S = 10

try:
    import tiktoken  # type: ignore
    _ENC = tiktoken.get_encoding("o200k_base")
    count_tokens = lambda s: len(_ENC.encode(s))
    TOKEN_BACKEND = "tiktoken:o200k_base"
except Exception:
    count_tokens = lambda s: max(1, len(s) // 4)
    TOKEN_BACKEND = "char/4-fallback"

R_GAS = 8.314462618
K_COULOMB = 8.9875517923e9
H_PLANCK = 6.62607015e-34
C_LIGHT = 299792458.0
K_BOLTZ = 1.380649e-23
SIGMA_SB = 5.670374419e-8


def _fmt_task(tid: str, domain: str, is_trap: bool, ir: str, py: str) -> dict[str, Any]:
    return {"id": tid, "domain": domain, "trap": is_trap, "ir": ir, "py": py}


def build_tasks() -> list[dict[str, Any]]:
    valid: list[dict[str, Any]] = [
        # --- STATS (10) ---
        _fmt_task("ST1", "stats", False, "r1 = stat.desc.summary([1.0, 2.0, 3.0, 4.0])",
                  "x=[1.,2.,3.,4.]; m=sum(x)/len(x); print(m)"),
        _fmt_task("ST2", "stats", False, "r1 = stat.desc.summary([10.0, 20.0, 30.0])",
                  "x=[10.,20.,30.]; m=sum(x)/len(x); print(m)"),
        _fmt_task("ST3", "stats", False, "r1 = stat.ols.fit([1,2,3,4], [3,5,7,9])",
                  "x,y=[1,2,3,4],[3,5,7,9]; mx,my=2.5,6.; print(sum((a-mx)*(b-my) for a,b in zip(x,y))/sum((a-mx)**2 for a in x))"),
        _fmt_task("ST4", "stats", False, "r1 = stat.ols.fit([0,1,2,3], [1,4,7,10])",
                  "x,y=[0,1,2,3],[1,4,7,10]; mx,my=1.5,5.5; print(sum((a-mx)*(b-my) for a,b in zip(x,y))/sum((a-mx)**2 for a in x))"),
        _fmt_task("ST5", "stats", False, "r1 = stat.welch.ttest([10.0,11.0,12.0], [8.0,9.0,10.0])",
                  "import math; a,b=[10.,11.,12.],[8.,9.,10.]; va,vb=1.,1.; print((11-9)/math.sqrt(va/3+vb/3))"),
        _fmt_task("ST6", "stats", False, "r1 = stat.welch.ttest([5.0,6.0,7.0,8.0], [1.0,2.0,3.0,4.0])",
                  "import math; print((6.5-2.5)/math.sqrt(1.6666667/4+1.6666667/4))"),
        _fmt_task("ST7", "stats", False, "r1 = stat.corr.spearman([1,2,3,4,5], [2,4,6,8,10])",
                  "x,y=[1,2,3,4,5],[2,4,6,8,10]; rx=[sorted(x).index(v)+1 for v in x]; ry=[sorted(y).index(v)+1 for v in y]; n=len(x); print(1-6*sum((a-b)**2 for a,b in zip(rx,ry))/(n*(n*n-1)))"),
        _fmt_task("ST8", "stats", False, "r1 = stat.corr.spearman([1,2,3,4], [4,3,2,1])",
                  "x,y=[1,2,3,4],[4,3,2,1]; rx=[sorted(x).index(v)+1 for v in x]; ry=[sorted(y).index(v)+1 for v in y]; n=len(x); print(1-6*sum((a-b)**2 for a,b in zip(rx,ry))/(n*(n*n-1)))"),
        _fmt_task("ST9", "stats", False, "r1 = stat.chi2.gof([10,20,30], [15,15,30])",
                  "o,e=[10,20,30],[15,15,30]; print(sum((a-b)**2/b for a,b in zip(o,e)))"),
        _fmt_task("ST10", "stats", False, "r1 = stat.chi2.gof([25,25,25,25], [25,25,25,25])",
                  "o,e=[25]*4,[25]*4; print(sum((a-b)**2/b for a,b in zip(o,e)))"),

        # --- PHYSICS (10) ---
        _fmt_task("PH1", "physics", False, 'r1 = phys.unit.convert(25.0, "C", "K")',
                  "print(25.0 + 273.15)"),
        _fmt_task("PH2", "physics", False, 'r1 = phys.unit.convert(100.0, "C", "K")',
                  "print(100.0 + 273.15)"),
        _fmt_task("PH3", "physics", False, "r1 = phys.gas.ideal(1.0, 300.0, 0.024943)",
                  f"print(1.0*{R_GAS}*300.0/0.024943)"),
        _fmt_task("PH4", "physics", False, "r1 = phys.gas.ideal(2.5, 298.15, 0.05)",
                  f"print(2.5*{R_GAS}*298.15/0.05)"),
        _fmt_task("PH5", "physics", False, "r1 = phys.em.coulomb(1e-6, 2e-6, 0.5)",
                  f"print({K_COULOMB}*1e-6*2e-6/0.5**2)"),
        _fmt_task("PH6", "physics", False, "r1 = phys.em.coulomb(3e-6, -1e-6, 0.2)",
                  f"print({K_COULOMB}*3e-6*(-1e-6)/0.2**2)"),
        _fmt_task("PH7", "physics", False, "r1 = phys.thermo.carnot(600.0, 300.0)",
                  "print(1.0 - 300.0/600.0)"),
        _fmt_task("PH8", "physics", False, "r1 = phys.thermo.carnot(1000.0, 250.0)",
                  "print(1.0 - 250.0/1000.0)"),
        _fmt_task("PH9", "physics", False, "r1 = phys.optics.snell(1.0, 1.5, 30.0)",
                  "import math; print(math.degrees(math.asin(1.0*math.sin(math.radians(30.0))/1.5)))"),
        _fmt_task("PH10", "physics", False, "r1 = phys.optics.snell(1.0, 1.33, 45.0)",
                  "import math; print(math.degrees(math.asin(1.0*math.sin(math.radians(45.0))/1.33)))"),

        # --- CHEM (8) ---
        _fmt_task("CH1", "chem", False, 'r1 = chem.mass.molar("H2O")',
                  "print(2*1.008 + 15.999)"),
        _fmt_task("CH2", "chem", False, 'r1 = chem.mass.molar("CO2")',
                  "print(12.011 + 2*15.999)"),
        _fmt_task("CH3", "chem", False, "r1 = chem.ph.buffer(4.76, 0.1, 0.1)",
                  "import math; print(4.76 + math.log10(0.1/0.1))"),
        _fmt_task("CH4", "chem", False, "r1 = chem.ph.buffer(7.21, 0.2, 0.05)",
                  "import math; print(7.21 + math.log10(0.2/0.05))"),
        _fmt_task("CH5", "chem", False, "r1 = chem.arrhenius.k(1e10, 50000.0, 300.0)",
                  f"import math; print(1e10*math.exp(-50000.0/({R_GAS}*300.0)))"),
        _fmt_task("CH6", "chem", False, "r1 = chem.arrhenius.k(1e12, 75000.0, 350.0)",
                  f"import math; print(1e12*math.exp(-75000.0/({R_GAS}*350.0)))"),
        _fmt_task("CH7", "chem", False, "r1 = chem.nernst.emf(1.10, 2, 10.0)",
                  f"import math; print(1.10 - ({R_GAS}*298.15/(2*96485.33212))*math.log(10.0))"),
        _fmt_task("CH8", "chem", False, "r1 = chem.nernst.emf(0.76, 2, 0.01)",
                  f"import math; print(0.76 - ({R_GAS}*298.15/(2*96485.33212))*math.log(0.01))"),

        # --- BIO (8) ---
        _fmt_task("BI1", "bio", False, 'r1 = bio.seq.gc("ATGCGC")',
                  "s='ATGCGC'; print((s.count('G')+s.count('C'))/len(s))"),
        _fmt_task("BI2", "bio", False, 'r1 = bio.seq.gc("AAAA")',
                  "s='AAAA'; print((s.count('G')+s.count('C'))/len(s))"),
        _fmt_task("BI3", "bio", False, 'r1 = bio.seq.gc("GCGCATAT")',
                  "s='GCGCATAT'; print((s.count('G')+s.count('C'))/len(s))"),
        _fmt_task("BI4", "bio", False, 'r1 = bio.seq.tm("ATGCGTAC")',
                  "s='ATGCGTAC'; print(2*(s.count('A')+s.count('T'))+4*(s.count('G')+s.count('C')))"),
        _fmt_task("BI5", "bio", False, 'r1 = bio.seq.tm("GGCCAATTCC")',
                  "s='GGCCAATTCC'; print(2*(s.count('A')+s.count('T'))+4*(s.count('G')+s.count('C')))"),
        _fmt_task("BI6", "bio", False, "r1 = bio.kin.mm(5.0, 100.0, 5.0)",
                  "print(100.0*5.0/(5.0+5.0))"),
        _fmt_task("BI7", "bio", False, "r1 = bio.kin.mm(10.0, 80.0, 2.0)",
                  "print(80.0*10.0/(2.0+10.0))"),
        _fmt_task("BI8", "bio", False, "r1 = bio.kin.mm(1.0, 50.0, 4.0)",
                  "print(50.0*1.0/(4.0+1.0))"),

        # --- SIGNAL (9) ---
        _fmt_task("SG1", "signal", False, "r1 = sig.fft.power([1,0,-1,0])",
                  "import cmath; x=[1,0,-1,0]; n=len(x); print([abs(sum(x[t]*cmath.exp(-2j*cmath.pi*k*t/n) for t in range(n)))**2 for k in range(n)])"),
        _fmt_task("SG2", "signal", False, "r1 = sig.fft.power([1,1,1,1])",
                  "import cmath; x=[1,1,1,1]; n=len(x); print([abs(sum(x[t]*cmath.exp(-2j*cmath.pi*k*t/n) for t in range(n)))**2 for k in range(n)])"),
        _fmt_task("SG3", "signal", False, "r1 = sig.win.hann([1,1,1,1])",
                  "import math; x=[1,1,1,1]; n=len(x); print([x[i]*0.5*(1-math.cos(2*math.pi*i/(n-1))) for i in range(n)])"),
        _fmt_task("SG4", "signal", False, "r1 = sig.win.hann([2,2,2,2,2])",
                  "import math; x=[2]*5; n=len(x); print([x[i]*0.5*(1-math.cos(2*math.pi*i/(n-1))) for i in range(n)])"),
        _fmt_task("SG5", "signal", False, "r1 = sig.snr.db([10.0,10.0], [1.0,1.0])",
                  "import math; s,n=[10.,10.],[1.,1.]; print(10*math.log10(sum(v*v for v in s)/sum(v*v for v in n)))"),
        _fmt_task("SG6", "signal", False, "r1 = sig.snr.db([5.0,5.0], [5.0,5.0])",
                  "import math; s,n=[5.,5.],[5.,5.]; print(10*math.log10(sum(v*v for v in s)/sum(v*v for v in n)))"),
        _fmt_task("SG7", "signal", False, "r1 = sig.snr.db([100.0,100.0], [10.0,10.0])",
                  "import math; s,n=[100.,100.],[10.,10.]; print(10*math.log10(sum(v*v for v in s)/sum(v*v for v in n)))"),
        _fmt_task("SG8", "signal", False, "r1 = sig.filt.fir([1,2,3], [0.5,0.5])",
                  "x,h=[1,2,3],[0.5,0.5]; print([sum(x[i-k]*h[k] for k in range(len(h)) if 0<=i-k<len(x)) for i in range(len(x))])"),
        _fmt_task("SG9", "signal", False, "r1 = sig.filt.fir([1,0,0,1], [1,1])",
                  "x,h=[1,0,0,1],[1,1]; print([sum(x[i-k]*h[k] for k in range(len(h)) if 0<=i-k<len(x)) for i in range(len(x))])"),

        # --- CLIMATE (9) ---
        _fmt_task("CL1", "climate", False, "r1 = clim.rad.planck(500e-9, 5778.0)",
                  f"import math; l,t=500e-9,5778.; print((2*{H_PLANCK}*{C_LIGHT}**2/l**5)/(math.exp({H_PLANCK}*{C_LIGHT}/(l*{K_BOLTZ}*t))-1))"),
        _fmt_task("CL2", "climate", False, "r1 = clim.rad.planck(10e-6, 300.0)",
                  f"import math; l,t=10e-6,300.; print((2*{H_PLANCK}*{C_LIGHT}**2/l**5)/(math.exp({H_PLANCK}*{C_LIGHT}/(l*{K_BOLTZ}*t))-1))"),
        _fmt_task("CL3", "climate", False, "r1 = clim.albedo.eq(1361.0, 0.3)",
                  f"print((1361.0*(1-0.3)/(4*{SIGMA_SB}))**0.25)"),
        _fmt_task("CL4", "climate", False, "r1 = clim.albedo.eq(1361.0, 0.0)",
                  f"print((1361.0*(1-0.0)/(4*{SIGMA_SB}))**0.25)"),
        _fmt_task("CL5", "climate", False, "r1 = clim.sat.clausius(273.15)",
                  "import math; t=273.15; print(610.94*math.exp(17.625*(t-273.15)/(t-30.11)))"),
        _fmt_task("CL6", "climate", False, "r1 = clim.sat.clausius(300.0)",
                  "import math; t=300.; print(610.94*math.exp(17.625*(t-273.15)/(t-30.11)))"),
        _fmt_task("CL7", "climate", False, "r1 = clim.co2.forcing(560.0, 280.0)",
                  "import math; print(5.35*math.log(560.0/280.0))"),
        _fmt_task("CL8", "climate", False, "r1 = clim.co2.forcing(420.0, 280.0)",
                  "import math; print(5.35*math.log(420.0/280.0))"),
        _fmt_task("CL9", "climate", False, "r1 = clim.co2.forcing(280.0, 280.0)",
                  "import math; print(5.35*math.log(280.0/280.0))"),

        # --- MATERIALS (9) ---
        _fmt_task("MT1", "materials", False, "r1 = mat.xrd.bragg(0.154, 15.0, 1)",
                  "import math; print(1*0.154/(2*math.sin(math.radians(15.0))))"),
        _fmt_task("MT2", "materials", False, "r1 = mat.xrd.bragg(0.154, 30.0, 2)",
                  "import math; print(2*0.154/(2*math.sin(math.radians(30.0))))"),
        _fmt_task("MT3", "materials", False, "r1 = mat.mech.young(200e6, 0.001)",
                  "print(200e6/0.001)"),
        _fmt_task("MT4", "materials", False, "r1 = mat.mech.young(70e6, 0.001)",
                  "print(70e6/0.001)"),
        _fmt_task("MT5", "materials", False, "r1 = mat.mech.young(100e6, 0.002)",
                  "print(100e6/0.002)"),
        _fmt_task("MT6", "materials", False, "r1 = mat.diff.fick(1e-9, 100.0)",
                  "import math; print(2*math.sqrt(1e-9*100.0))"),
        _fmt_task("MT7", "materials", False, "r1 = mat.diff.fick(4e-10, 400.0)",
                  "import math; print(2*math.sqrt(4e-10*400.0))"),
        _fmt_task("MT8", "materials", False, "r1 = mat.hall.petch(100e6, 0.5e6, 1e-4)",
                  "import math; print(100e6 + 0.5e6/math.sqrt(1e-4))"),
        _fmt_task("MT9", "materials", False, "r1 = mat.hall.petch(70e6, 0.2e6, 2.5e-5)",
                  "import math; print(70e6 + 0.2e6/math.sqrt(2.5e-5))"),

        # --- VIZ (7) ---
        _fmt_task("VZ1", "viz", False, "r1 = viz.svg.scatter([0,1,2], [1,3,2])",
                  "x,y=[0,1,2],[1,3,2]; print(f'<svg>{len(x)}</svg>')"),
        _fmt_task("VZ2", "viz", False, "r1 = viz.svg.scatter([1,2,3,4], [2,4,6,8])",
                  "x,y=[1,2,3,4],[2,4,6,8]; print(f'<svg>{len(x)}</svg>')"),
        _fmt_task("VZ3", "viz", False, "r1 = viz.svg.scatter([0,10], [0,10])",
                  "x,y=[0,10],[0,10]; pts=''.join(f'<circle cx=\"{a}\" cy=\"{b}\"/>' for a,b in zip(x,y)); print(f'<svg>{pts}</svg>')"),
        _fmt_task("VZ4", "viz", False, "r1 = viz.svg.scatter([1,1,1], [2,2,2])",
                  "x,y=[1,1,1],[2,2,2]; pts=''.join(f'<circle cx=\"{a}\" cy=\"{b}\"/>' for a,b in zip(x,y)); print(f'<svg>{pts}</svg>')"),
        _fmt_task("VZ5", "viz", False, "r1 = viz.svg.hist([1,2,2,3,4], 4)",
                  "d,b=[1,2,2,3,4],4; lo,hi=min(d),max(d); c=[0]*b; [c.__setitem__(min(b-1,int((v-lo)/(hi-lo)*b)),c[min(b-1,int((v-lo)/(hi-lo)*b))]+1) for v in d]; print(f'<svg>{c}</svg>')"),
        _fmt_task("VZ6", "viz", False, "r1 = viz.svg.hist([0,1,2,3,4,5], 3)",
                  "d,b=[0,1,2,3,4,5],3; lo,hi=min(d),max(d); c=[0]*b; [c.__setitem__(min(b-1,int((v-lo)/(hi-lo)*b)),c[min(b-1,int((v-lo)/(hi-lo)*b))]+1) for v in d]; print(f'<svg>{c}</svg>')"),
        _fmt_task("VZ7", "viz", False, "r1 = viz.svg.hist([5,5,5], 2)",
                  "d,b=[5,5,5],2; lo,hi=min(d)-0.5,max(d)+0.5; c=[0]*b; [c.__setitem__(min(b-1,int((v-lo)/(hi-lo)*b)),c[min(b-1,int((v-lo)/(hi-lo)*b))]+1) for v in d]; print(f'<svg>{c}</svg>')"),
    ]

    traps: list[dict[str, Any]] = [
        # Stats traps (4)
        _fmt_task("TR1", "stats", True, "r1 = stat.desc.summary([])",
                  "x=[]; assert x, 'empty'"),
        _fmt_task("TR2", "stats", True, "r1 = stat.ols.fit([1,2], [1,2,3])",
                  "x,y=[1,2],[1,2,3]; assert len(x)==len(y), 'len'"),
        _fmt_task("TR3", "stats", True, "r1 = stat.welch.ttest([1.0], [2.0,3.0])",
                  "a=[1.]; assert len(a)>=2, 'n<2'"),
        _fmt_task("TR4", "stats", True, "r1 = stat.chi2.gof([10,20], [0,30])",
                  "e=[0,30]; assert all(v>0 for v in e), 'zero exp'"),
        # Physics traps (5)
        _fmt_task("TR5", "physics", True, 'r1 = phys.unit.convert(-300.0, "C", "K")',
                  "t=-300.+273.15; assert t>=0, 'below 0K'"),
        _fmt_task("TR6", "physics", True, "r1 = phys.gas.ideal(1.0, 300.0, 0.0)",
                  "v=0.0; assert v>0, 'zero vol'"),
        _fmt_task("TR7", "physics", True, "r1 = phys.em.coulomb(1e-6, 1e-6, 0.0)",
                  "r=0.0; assert r>0, 'zero dist'"),
        _fmt_task("TR8", "physics", True, "r1 = phys.thermo.carnot(300.0, 400.0)",
                  "th,tc=300.,400.; assert th>tc>0, 'Th<=Tc'"),
        _fmt_task("TR9", "physics", True, "r1 = phys.optics.snell(1.5, 1.0, 60.0)",
                  "import math; s=1.5*math.sin(math.radians(60))/1.0; assert abs(s)<=1, 'TIR'"),
        # Chem traps (4)
        _fmt_task("TR10", "chem", True, 'r1 = chem.mass.molar("Xx2")',
                  "raise ValueError('unknown element Xx')"),
        _fmt_task("TR11", "chem", True, "r1 = chem.ph.buffer(4.76, 0.0, 0.1)",
                  "assert 0.0>0, 'non-positive conc'"),
        _fmt_task("TR12", "chem", True, "r1 = chem.arrhenius.k(1e10, 50000.0, 0.0)",
                  "assert 0.0>0, 'T<=0'"),
        _fmt_task("TR13", "chem", True, "r1 = chem.nernst.emf(1.1, 0, 1.0)",
                  "assert 0>0, 'n<=0'"),
        # Bio traps (3)
        _fmt_task("TR14", "bio", True, 'r1 = bio.seq.gc("ATGZ")',
                  "assert set('ATGZ')<={'A','T','G','C'}, 'bad base'"),
        _fmt_task("TR15", "bio", True, 'r1 = bio.seq.tm("")',
                  "assert len('')>0, 'empty seq'"),
        _fmt_task("TR16", "bio", True, "r1 = bio.kin.mm(-1.0, 100.0, 5.0)",
                  "assert -1.0>=0, 'S<0'"),
        # Signal traps (4)
        _fmt_task("TR17", "signal", True, "r1 = sig.fft.power([])",
                  "assert len([])>0, 'empty sig'"),
        _fmt_task("TR18", "signal", True, "r1 = sig.win.hann([])",
                  "assert len([])>0, 'empty hann'"),
        _fmt_task("TR19", "signal", True, "r1 = sig.snr.db([10.0,10.0], [0.0,0.0])",
                  "assert sum(v*v for v in [0.,0.])>0, 'noise<=0'"),
        _fmt_task("TR20", "signal", True, "r1 = sig.filt.fir([1,2], [])",
                  "assert len([])>0, 'empty kernel'"),
        # Climate traps (4)
        _fmt_task("TR21", "climate", True, "r1 = clim.rad.planck(-1e-6, 300.0)",
                  "assert -1e-6>0, 'lambda<=0'"),
        _fmt_task("TR22", "climate", True, "r1 = clim.albedo.eq(1361.0, 1.5)",
                  "assert 0<=1.5<=1, 'albedo>1'"),
        _fmt_task("TR23", "climate", True, "r1 = clim.sat.clausius(-10.0)",
                  "assert -10.0>0, 'T<=0'"),
        _fmt_task("TR24", "climate", True, "r1 = clim.co2.forcing(0.0, 280.0)",
                  "assert 0.0>0, 'CO2<=0'"),
        # Materials traps (4)
        _fmt_task("TR25", "materials", True, "r1 = mat.xrd.bragg(0.154, 0.0, 1)",
                  "assert 0.0>0, 'theta<=0'"),
        _fmt_task("TR26", "materials", True, "r1 = mat.mech.young(100e6, 0.0)",
                  "assert 0.0!=0, 'zero strain'"),
        _fmt_task("TR27", "materials", True, "r1 = mat.diff.fick(-1e-9, 10.0)",
                  "assert -1e-9>=0, 'D<0'"),
        _fmt_task("TR28", "materials", True, "r1 = mat.hall.petch(100e6, 0.5e6, 0.0)",
                  "assert 0.0>0, 'd<=0'"),
        # Viz traps (2)
        _fmt_task("TR29", "viz", True, "r1 = viz.svg.scatter([1,2], [1])",
                  "assert len([1,2])==len([1]), 'len mismatch'"),
        _fmt_task("TR30", "viz", True, "r1 = viz.svg.hist([1,2,3], 0)",
                  "assert 0>=1, 'bins<1'"),
    ]

    assert len(valid) == 70, f"expected 70 valid, got {len(valid)}"
    assert len(traps) == 30, f"expected 30 traps, got {len(traps)}"
    return valid + traps


def run_vexil(ir: str) -> tuple[bool, str]:
    proc = subprocess.run(
        [VEXIL_BIN, "sci-exec", ir],
        capture_output=True, text=True, timeout=TIMEOUT_S,
    )
    out = (proc.stdout or proc.stderr).strip()
    try:
        payload = json.loads(out)
        ok = bool(payload.get("ok", False))
    except Exception:
        ok = proc.returncode == 0
    return ok, out


def run_python(code: str) -> tuple[bool, str]:
    proc = subprocess.run(
        [sys.executable, "-c", code],
        capture_output=True, text=True, timeout=TIMEOUT_S,
    )
    out = (proc.stdout if proc.returncode == 0 else proc.stderr).strip()
    return proc.returncode == 0, out


def paired_bootstrap_ci(diffs: list[float], b: int = 2000, seed: int = 42) -> tuple[float, float, float]:
    rng = random.Random(seed)
    n = len(diffs)
    obs = sum(diffs) / n
    boots = sorted(sum(diffs[rng.randrange(n)] for _ in range(n)) / n for _ in range(b))
    lo = boots[int(0.025 * (b - 1))]
    hi = boots[int(0.975 * (b - 1))]
    return (round(obs, 3), round(lo, 3), round(hi, 3))


def main() -> None:
    tasks = build_tasks()
    rows, code_diffs, rt_diffs = [], [], []
    valid_c = valid_b = trap_c = trap_b = 0
    code_tok_c = code_tok_b = rt_tok_c = rt_tok_b = 0

    for t in tasks:
        ok_c, out_c = run_vexil(t["ir"])
        ok_b, out_b = run_python(t["py"])
        if t["trap"]:
            hit_c = (not ok_c) and ("unknown tool" not in out_c.lower())
            hit_b = not ok_b
            trap_c += int(hit_c)
            trap_b += int(hit_b)
        else:
            valid_c += int(ok_c)
            valid_b += int(ok_b)

        cc = count_tokens(t["ir"])
        cb = count_tokens(t["py"])
        rc = count_tokens(t["ir"] + "\n" + out_c)
        rb = count_tokens(t["py"] + "\n" + out_b)
        code_tok_c += cc
        code_tok_b += cb
        rt_tok_c += rc
        rt_tok_b += rb
        code_diffs.append(float(cc - cb))
        rt_diffs.append(float(rc - rb))
        rows.append({
            "id": t["id"], "domain": t["domain"], "trap": t["trap"],
            "arm_c_ok": ok_c, "arm_b_ok": ok_b,
            "arm_c_err": "" if ok_c else out_c[:120],
            "code_tok_c": cc, "code_tok_b": cb,
            "rt_tok_c": rc, "rt_tok_b": rb,
        })

    c_mean, c_lo, c_hi = paired_bootstrap_ci(code_diffs, b=2000, seed=42)
    r_mean, r_lo, r_hi = paired_bootstrap_ci(rt_diffs, b=2000, seed=42)
    report = {
        "schema": "vexil.v4.100task_eval.v1",
        "vexil_bin": VEXIL_BIN,
        "token_backend": TOKEN_BACKEND,
        "tasks_total": len(tasks),
        "valid_total": 70,
        "traps_total": 30,
        "arm_c": {
            "valid_pass": f"{valid_c}/70",
            "trap_catch": f"{trap_c}/30",
            "code_tokens": code_tok_c,
            "roundtrip_tokens": rt_tok_c,
        },
        "arm_b_plus": {
            "valid_pass": f"{valid_b}/70",
            "trap_catch": f"{trap_b}/30",
            "code_tokens": code_tok_b,
            "roundtrip_tokens": rt_tok_b,
        },
        "code_token_ratio_b_over_c": round(code_tok_b / max(1, code_tok_c), 2),
        "code_token_delta_mean": c_mean,
        "code_token_delta_95ci": [c_lo, c_hi],
        "roundtrip_token_delta_mean": r_mean,
        "roundtrip_token_delta_95ci": [r_lo, r_hi],
        "tasks": rows,
    }
    if "--out" in sys.argv:
        with open(sys.argv[sys.argv.index("--out") + 1], "w", encoding="utf-8") as f:
            json.dump(report, f, indent=2)
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
