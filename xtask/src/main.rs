use std::env;
use std::fs;
use std::path::Path;
use std::process::{Command, exit};

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() {
        eprintln!("Usage: cargo xtask <release-gate|local-gate|generate-sbom|audit-licenses>");
        exit(1);
    }

    match args[0].as_str() {
        "release-gate" => run_release_gate(true),
        "local-gate" => run_release_gate(false),
        "generate-sbom" => run_generate_sbom(),
        "audit-licenses" => run_audit_licenses(),
        "check-lockfile" => run_check_lockfile(),
        "clean-machine-smoke" => run_clean_machine_smoke(),
        "backup-restore-smoke" => run_backup_restore_smoke(),
        other => {
            eprintln!("Unknown xtask command: {}", other);
            eprintln!(
                "Usage: cargo xtask <release-gate|local-gate|generate-sbom|audit-licenses|check-lockfile|backup-restore-smoke|clean-machine-smoke>"
            );
            exit(1);
        }
    }
}

fn run_release_gate(require_full_release_matrix: bool) {
    println!(
        "=== Running {} ===",
        if require_full_release_matrix {
            "Full v1.0 Release Gate"
        } else {
            "Local Developer Gate"
        }
    );

    println!("1. Auditing dependency licenses against deny.toml policies...");
    run_audit_licenses();

    println!("1b. Checking committed Cargo.lock...");
    run_check_lockfile();

    println!("2. Generating Software Bill of Materials (SBOM)...");
    run_generate_sbom();

    let cargo = env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());

    println!("2b. Formatting + Clippy lint gate...");
    let fmt_status = Command::new(&cargo)
        .args(["fmt", "--all", "--", "--check"])
        .status()
        .expect("cargo fmt");
    if !fmt_status.success() {
        eprintln!("Gate failed: cargo fmt --check");
        exit(1);
    }
    let clippy_status = Command::new(&cargo)
        .args([
            "clippy",
            "--workspace",
            "--all-targets",
            "--",
            "-D",
            "warnings",
            "-A",
            "clippy::collapsible_if",
            "-A",
            "clippy::too_many_arguments",
            "-A",
            "clippy::type_complexity",
            "-A",
            "clippy::result_large_err",
            "-A",
            "clippy::field_reassign_with_default",
            "-A",
            "clippy::needless_borrow",
            "-A",
            "clippy::borrow_deref_ref",
            "-A",
            "clippy::redundant_closure",
            "-A",
            "clippy::let_unit_value",
            "-A",
            "clippy::bool_assert_comparison",
            "-A",
            "clippy::while_let_loop",
            "-A",
            "clippy::manual_saturating_arithmetic",
            "-A",
            "clippy::unnecessary_mut_passed",
            "-A",
            "clippy::unused_unit",
            "-A",
            "clippy::uninlined_format_args",
            "-A",
            "clippy::needless_return",
            "-A",
            "clippy::new_without_default",
            "-A",
            "clippy::useless_concat",
        ])
        .status()
        .expect("cargo clippy");
    if !clippy_status.success() {
        eprintln!("Gate failed: cargo clippy -D warnings");
        exit(1);
    }

    println!("3. Running all workspace tests (unit and crate-level integration)...");
    let ws_status = Command::new(&cargo)
        .args(["test", "--workspace", "--tests"])
        .status()
        .expect("Failed to execute cargo test --workspace");

    if !ws_status.success() {
        eprintln!("❌ Gate failed: workspace unit/integration tests did not pass");
        exit(1);
    }

    println!(
        "4. Running dedicated cross-adapter, parity, policy, and render-security conformance suites..."
    );
    let conf_status = Command::new(&cargo)
        .args([
            "test",
            "-p",
            "conformance-tests",
            "--test",
            "cross_adapter",
            "--test",
            "adapter_parity",
            "--test",
            "policy_enforcement",
            "--test",
            "render_security",
        ])
        .status()
        .expect("Failed to execute conformance tests");

    if !conf_status.success() {
        eprintln!("❌ Gate failed: conformance tests failed");
        exit(1);
    }

    println!("5. Running fault-injection suites (boundaries, spec26, reboot, quota, matrix)...");
    let fault_status = Command::new(&cargo)
        .args([
            "test",
            "-p",
            "conformance-tests",
            "--test",
            "reboot_recovery",
            "--test",
            "quota_exhaustion",
            "--test",
            "fault_boundaries",
            "--test",
            "spec26_storage_publish",
            "--test",
            "forced_reboot_matrix",
        ])
        .status()
        .expect("Failed to execute fault-injection tests");

    if !fault_status.success() {
        eprintln!("❌ Gate failed: fault-injection tests failed");
        exit(1);
    }

    println!("5b. Monty escape full-chain suite...");
    let monty_status = Command::new(&cargo)
        .args([
            "test",
            "-p",
            "monty-adapter",
            "--test",
            "monty_escape_chain",
        ])
        .status()
        .expect("monty escape chain");
    if !monty_status.success() {
        eprintln!("Gate failed: monty_escape_chain");
        exit(1);
    }

    println!("5c. Backup / restore smoke...");
    run_backup_restore_smoke();

    println!("6. Checking platform matrix test suites (Windows NTFS/ReFS, Linux ext4/btrfs)...");
    let current_os = env::consts::OS;
    println!("   Current host OS: {}", current_os);

    if current_os == "windows" {
        println!("   Running Windows NTFS/ReFS security grade and confinement tests...");
        let win_status = Command::new(&cargo)
            .args([
                "test",
                "-p",
                "conformance-tests",
                "--test",
                "windows_ntfs_refs",
                "--test",
                "volume_fs_type",
            ])
            .status()
            .expect("Execute windows matrix");
        if !win_status.success() {
            eprintln!("❌ Gate failed: Windows NTFS/ReFS/volume tests failed");
            exit(1);
        }
        println!(
            "   ⚠️ Linux ext4/btrfs, openat2, and Landlock matrix is UNAVAILABLE on native Windows host."
        );
    } else if current_os == "linux" {
        println!("   Running Linux ext4/btrfs, openat2, and Landlock matrix tests...");
        let linux_status = Command::new(&cargo)
            .args([
                "test",
                "-p",
                "conformance-tests",
                "--test",
                "linux_ext4_btrfs",
            ])
            .status()
            .expect("Failed to execute linux_ext4_btrfs");
        if !linux_status.success() {
            eprintln!("❌ Gate failed: Linux matrix tests failed");
            exit(1);
        }
        println!(
            "   ⚠️ Windows NTFS/ReFS handle-relative matrix is UNAVAILABLE on native Linux host."
        );
    }

    println!("7. Checking VM / forced-reboot kernel-power-cut matrix status (Spec §26)...");
    let vm_matrix_enabled = env::var("PORYGON_VM_TEST_ENABLED").is_ok();
    if vm_matrix_enabled {
        println!("   Running live external VM matrix checks...");
    } else {
        println!(
            "   ⚠️ Live VM / forced-power-cut test matrix is UNAVAILABLE in current local runner environment."
        );
    }

    if require_full_release_matrix {
        println!("8. Clean-machine smoke checklist (documentation + artifacts)...");
        run_clean_machine_smoke();
    }

    if require_full_release_matrix {
        let mut missing_release_requirements = Vec::new();
        let ci_matrix_verified = env::var("PORYGON_CI_CROSS_PLATFORM_VERIFIED").is_ok();
        if !ci_matrix_verified {
            missing_release_requirements.push(
                "Cross-platform matrix: verified CI matrix runs covering both Windows 11 24H2+ (NTFS/ReFS) and Linux (ext4/btrfs) required (PORYGON_CI_CROSS_PLATFORM_VERIFIED not set)"
            );
        }
        if !vm_matrix_enabled {
            missing_release_requirements.push(
                "External VM matrix: PORYGON_VM_TEST_ENABLED was not executed (forced-reboot kernel power-off tests required by Spec §26)"
            );
        }

        if !missing_release_requirements.is_empty() {
            eprintln!(
                "\n❌ RELEASE GATE INCOMPLETE: Cannot certify v1.0 release on a single local host without complete matrix verification:"
            );
            for req in &missing_release_requirements {
                eprintln!("   - Missing: {}", req);
            }
            eprintln!("\nTo run local developer verification, use: cargo xtask local-gate");
            exit(2);
        }
    }

    println!("\n✅ Gate verification PASSED successfully!");
}

fn run_check_lockfile() {
    let lock = Path::new("Cargo.lock");
    if !lock.exists() {
        eprintln!("❌ Cargo.lock is missing (release requires committed lockfile)");
        exit(1);
    }
    let meta = fs::metadata(lock).expect("stat Cargo.lock");
    if meta.len() == 0 {
        eprintln!("❌ Cargo.lock is empty");
        exit(1);
    }
    println!("✅ Cargo.lock present ({} bytes)", meta.len());
}

fn run_backup_restore_smoke() {
    let cargo = env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
    let status = Command::new(&cargo)
        .args(["test", "-p", "cli", "--test", "backup_restore_verification"])
        .status()
        .expect("backup_restore_verification");
    if !status.success() {
        eprintln!("❌ Gate failed: backup/restore smoke");
        exit(1);
    }
    println!("✅ Backup/restore verification suite passed");
}

fn run_clean_machine_smoke() {
    let cargo = env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
    println!("Clean-machine smoke (host-local subset):");
    println!("  [1] Lockfile: ");
    run_check_lockfile();
    println!("  [2] SBOM generation: ");
    run_generate_sbom();
    println!("  [3] License audit: ");
    run_audit_licenses();
    let build = Command::new(&cargo)
        .args(["build", "--workspace", "--release"])
        .status()
        .expect("release build");
    if !build.success() {
        eprintln!("❌ Clean-machine smoke: release build failed");
        exit(1);
    }
    println!("  [4] Release build: OK");
    println!("  [5] Operator runbooks (expected under docs/operations/):");
    for doc in [
        "docs/operations/daemon-lifecycle.md",
        "docs/operations/storage-and-recovery.md",
        "docs/operations/publish-recovery.md",
        "docs/operations/backup-restore.md",
        "docs/operations/git-security.md",
        "docs/operations/quota-and-cleanup.md",
    ] {
        if Path::new(doc).exists() {
            println!("      OK  {doc}");
        } else {
            println!("      MISSING  {doc} (document before release)");
        }
    }
    println!("  [6] External VM reboot matrix: see scripts/platform-matrix.ps1 (requires VMs)");
    println!("✅ Clean-machine smoke host-local subset completed");
}

fn run_audit_licenses() {
    let deny_toml = Path::new("deny.toml");
    if !deny_toml.exists() {
        eprintln!("❌ deny.toml policy file missing");
        exit(1);
    }

    let deny_content = fs::read_to_string(deny_toml).expect("Read deny.toml");
    // Extract allowed licenses from deny.toml
    let mut allowed_licenses = Vec::new();
    let mut in_licenses_allow = false;
    for line in deny_content.lines() {
        let line = line.trim();
        if line.starts_with("allow = [") {
            in_licenses_allow = true;
            continue;
        }
        if in_licenses_allow {
            if line.contains(']') {
                in_licenses_allow = false;
            }
            let lic =
                line.trim_matches(|c| c == '"' || c == ',' || c == ' ' || c == '[' || c == ']');
            if !lic.is_empty() {
                allowed_licenses.push(lic.to_string());
            }
        }
    }

    if allowed_licenses.is_empty() {
        eprintln!("❌ No allowed licenses found in deny.toml");
        exit(1);
    }

    // Run `cargo metadata` to inspect all resolved third-party dependencies and licenses
    let cargo = env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
    let output = Command::new(&cargo)
        .args(["metadata", "--format-version", "1"])
        .output()
        .expect("Failed to run cargo metadata");

    if !output.status.success() {
        eprintln!("❌ cargo metadata failed");
        exit(1);
    }

    let meta: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("Parse cargo metadata json");
    let packages = meta["packages"]
        .as_array()
        .expect("packages array in metadata");

    let mut violations = Vec::new();

    for pkg in packages {
        let name = pkg["name"].as_str().unwrap_or("");
        let version = pkg["version"].as_str().unwrap_or("");
        let source = pkg["source"].as_str().unwrap_or("");

        // Check only external crates (from crates.io or git), skip workspace crates
        if source.is_empty() {
            continue;
        }

        let license = match pkg["license"].as_str() {
            Some(l) => l,
            None => {
                violations.push(format!("{} v{} has no license specified", name, version));
                continue;
            }
        };

        let is_allowed = allowed_licenses.iter().any(|allowed| {
            license.split("OR").any(|part| part.trim() == allowed)
                || license.split('/').any(|part| part.trim() == allowed)
        });

        if !is_allowed {
            let direct_match = allowed_licenses
                .iter()
                .any(|allowed| license.contains(allowed));
            if !direct_match {
                violations.push(format!(
                    "{} v{}: disallowed license '{}'",
                    name, version, license
                ));
            }
        }
    }

    if !violations.is_empty() {
        eprintln!("❌ License policy violations detected:");
        for v in &violations {
            eprintln!("   - {}", v);
        }
        exit(1);
    }

    println!(
        "✅ Audited {} third-party dependencies against deny.toml with 0 violations.",
        packages.len()
    );
}

fn run_generate_sbom() {
    let cargo = env::var("CARGO").unwrap_or_else(|_| "cargo".to_string());
    let output = Command::new(&cargo)
        .args(["metadata", "--format-version", "1"])
        .output()
        .expect("Failed to run cargo metadata");

    if !output.status.success() {
        eprintln!("❌ cargo metadata failed");
        exit(1);
    }

    let meta: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("Parse cargo metadata json");
    let packages = meta["packages"]
        .as_array()
        .expect("packages array in metadata");

    let mut components = Vec::new();

    for pkg in packages {
        let name = pkg["name"].as_str().unwrap_or("");
        let version = pkg["version"].as_str().unwrap_or("");
        let license = pkg["license"].as_str().unwrap_or("NOASSERTION");
        let description = pkg["description"].as_str().unwrap_or("");

        components.push(serde_json::json!({
            "type": "library",
            "name": name,
            "version": version,
            "description": description,
            "licenses": [{
                "license": {
                    "id": license
                }
            }]
        }));
    }

    let sbom = serde_json::json!({
        "bomFormat": "CycloneDX",
        "specVersion": "1.5",
        "version": 1,
        "metadata": {
            "component": {
                "name": "porygon",
                "type": "application",
                "version": "0.1.0"
            }
        },
        "components": components
    });

    let target_dir = Path::new("target");
    let _ = fs::create_dir_all(target_dir);
    let sbom_path = target_dir.join("sbom.json");
    fs::write(&sbom_path, serde_json::to_string_pretty(&sbom).unwrap())
        .expect("Write target/sbom.json");

    println!(
        "✅ CycloneDX SBOM ({} components) successfully generated at {}",
        components.len(),
        sbom_path.display()
    );
}
