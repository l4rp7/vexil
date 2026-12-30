use std::fs;
use std::process::Command;

#[test]
fn v321_fma_parity_between_native_bin_and_cdylib() {
    let vexil_bin = env!("CARGO_BIN_EXE_vexil");
    let tmp_dir = std::env::temp_dir().join("vexil_v321_fma_parity_test");
    let _ = fs::remove_dir_all(&tmp_dir);
    fs::create_dir_all(&tmp_dir).expect("create temp dir");

    // 1.0 + 2^-27 and 1.0 - 2^-27:
    // Exact product = 1 - 2^-54.
    // Unfused IEEE-754 round-to-nearest-even: (a * b) rounds to 1.0, so (a * b) + (-1.0) == 0.0.
    // Fused FMA: fma(a, b, -1.0) == -2^-54 != 0.0.
    // With -ffp-contract=off in both compile_c_to_bin and compile_c_to_cdylib, both MUST return 0.0.
    let vxl_path = tmp_dir.join("fma_probe.vxl");
    let vxl_src = r#"fn fma_eval(a: float, b: float, c: float) -> float {
    return a * b + c;
}

fn main() -> int @[io] {
    let eps: float = 1.0 / 134217728.0;
    let a: float = 1.0 + eps;
    let b: float = 1.0 - eps;
    let r: float = fma_eval(a, b, -1.0);
    if r == 0.0 {
        print(0);
    } else {
        print(1);
    }
    return 0;
}
"#;
    fs::write(&vxl_path, vxl_src).expect("write fma_probe.vxl");

    let bin_out = tmp_dir.join("fma_probe_bin");
    let build_bin = Command::new(vexil_bin)
        .args(&[
            "build",
            vxl_path.to_str().unwrap(),
            "-o",
            bin_out.to_str().unwrap(),
        ])
        .output()
        .expect("run vexil build bin");
    assert!(
        build_bin.status.success(),
        "vexil build bin failed: {}",
        String::from_utf8_lossy(&build_bin.stderr)
    );

    let run_bin = Command::new(&bin_out).output().expect("run native bin");
    assert!(run_bin.status.success(), "native bin exited non-zero");
    let bin_code: i64 = String::from_utf8_lossy(&run_bin.stdout)
        .trim()
        .parse()
        .expect("parse native bin output");
    assert_eq!(
        bin_code, 0,
        "native bin suffered FMA contraction drift (expected unfused 0.0 -> code 0, got {})",
        bin_code
    );

    let so_base = tmp_dir.join("fma_probe_lib");
    let build_so = Command::new(vexil_bin)
        .args(&[
            "build",
            vxl_path.to_str().unwrap(),
            "--target",
            "cdylib",
            "-o",
            so_base.to_str().unwrap(),
        ])
        .output()
        .expect("run vexil build cdylib");
    assert!(
        build_so.status.success(),
        "vexil build cdylib failed: {}",
        String::from_utf8_lossy(&build_so.stderr)
    );

    let py_wrapper = tmp_dir.join("fma_probe_lib.py");
    assert!(py_wrapper.exists(), "expected python ctypes wrapper at {:?}", py_wrapper);

    let py_probe = format!(
        "import importlib.util, struct\n\
         spec = importlib.util.spec_from_file_location('fma_probe_lib', {:?})\n\
         mod = importlib.util.module_from_spec(spec)\n\
         spec.loader.exec_module(mod)\n\
         eps = 1.0 / 134217728.0\n\
         v = mod.fma_eval(1.0 + eps, 1.0 - eps, -1.0)\n\
         print(struct.unpack('<Q', struct.pack('<d', v))[0])\n",
        py_wrapper.to_str().unwrap()
    );
    let run_so = Command::new("python3")
        .args(&["-c", &py_probe])
        .output()
        .expect("run python ctypes probe");
    assert!(
        run_so.status.success(),
        "python ctypes probe failed: {}",
        String::from_utf8_lossy(&run_so.stderr)
    );
    let so_bits: u64 = String::from_utf8_lossy(&run_so.stdout)
        .trim()
        .parse()
        .expect("parse cdylib u64 bits");

    assert_eq!(
        so_bits,
        0.0_f64.to_bits(),
        "cdylib suffered FMA contraction drift (expected 0x0, got {:#018x})",
        so_bits
    );

    let _ = fs::remove_dir_all(&tmp_dir);
}

#[test]
fn v321_kernel_check_error_json_reports_current_kernel_version() {
    let vexil_bin = env!("CARGO_BIN_EXE_vexil");
    let tmp_dir = std::env::temp_dir().join("vexil_v321_kernel_err_test");
    let _ = fs::remove_dir_all(&tmp_dir);
    fs::create_dir_all(&tmp_dir).expect("create temp dir");

    let bad_witness = tmp_dir.join("forged.witness.json");
    fs::write(&bad_witness, r#"{"schema":"vexil.proof_witness.v1","steps":[]}"#)
        .expect("write forged witness");

    let out = Command::new(vexil_bin)
        .args(&["kernel-check", bad_witness.to_str().unwrap()])
        .output()
        .expect("run vexil kernel-check");
    assert!(!out.status.success(), "forged witness must exit non-zero");
    let stderr = String::from_utf8_lossy(&out.stderr);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let combined = format!("{}{}", stdout, stderr);
    assert!(
        combined.contains(r#""kernel":"vexil-kernel-1.2""#),
        "expected current kernel version in error JSON, got: {}",
        combined
    );
    assert!(
        !combined.contains(r#""kernel":"vexil-kernel-1.0""#),
        "stale vexil-kernel-1.0 must not appear in error JSON: {}",
        combined
    );

    let _ = fs::remove_dir_all(&tmp_dir);
}
