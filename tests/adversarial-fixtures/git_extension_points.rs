//! Adversarial Git configuration fixtures: every major repository-controlled
//! process-execution extension point must fail to launch under ConstrainedGitRunner
//! (Spec §13.1, AE3, Plan Verification Contract).

mod common;

use common::{AdversarialRepo, assert_no_markers, marker, write_marker_script};
use git_engine::{ConstrainedGitRunner, TemporaryIndexContext};
use std::fs;
use std::path::Path;

fn shell_touch_cmd(marker_path: &std::path::Path) -> String {
    #[cfg(windows)]
    {
        format!("cmd /c echo pwned> \"{}\"", marker_path.display())
    }
    #[cfg(not(windows))]
    {
        format!("sh -c 'printf pwned > \"{}\"'", marker_path.display())
    }
}

fn plant_local_config(root: &Path, key: &str, marker_path: &std::path::Path) {
    let cmd = shell_touch_cmd(marker_path);
    let status = std::process::Command::new("git")
        .args(["config", "--local", key, &cmd])
        .current_dir(root)
        .status()
        .expect("git config failed");
    assert!(status.success(), "failed to plant config {key}");
}

#[test]
fn adversarial_git_config_all_extension_points_blocked() {
    let repo = AdversarialRepo::new();
    let root = repo.path();
    let mut markers: Vec<std::path::PathBuf> = Vec::new();

    // Lifecycle hooks
    let hooks_dir = root.join(".git/hooks");
    fs::create_dir_all(&hooks_dir).unwrap();
    for hook in [
        "pre-commit",
        "post-commit",
        "pre-push",
        "prepare-commit-msg",
        "post-checkout",
        "post-merge",
        "pre-rebase",
    ] {
        let m = marker(root, &format!("{hook}.marker"));
        write_marker_script(&hooks_dir.join(hook), &m);
        markers.push(m);
    }

    // Local config extension points
    let config_keys = [
        "filter.evil.clean",
        "filter.evil.smudge",
        "filter.evil.process",
        "diff.external",
        "diff.astextplain.textconv",
        "merge.evil.driver",
        "merge.tool",
        "interactive.diffFilter",
        "core.editor",
        "core.pager",
        "sequence.editor",
        "tag.editor",
        "credential.helper",
        "gpg.program",
        "core.fsmonitor",
        "submodule.evil.update",
        "filter.lfs.clean",
    ];
    for key in config_keys {
        let m = marker(root, &format!("{}.marker", key.replace('.', "_")));
        plant_local_config(root, key, &m);
        markers.push(m);
    }

    fs::write(root.join(".gitattributes"), "* filter=evil\n").unwrap();
    fs::write(root.join("payload.bin"), b"adversarial-payload\n").unwrap();

    let runner = ConstrainedGitRunner::default();

    // Inspection
    let _ = runner.read_head_commit(root);
    let _ = runner.read_status_z(root);
    let _ = runner.run_git(root, &["ls-files", "-z", "--stage"]);
    let _ = runner.run_git(root, &["check-attr", "-z", "filter", "--", "payload.bin"]);
    let _ = runner.run_git(root, &["rev-parse", "--is-inside-work-tree"]);
    let _ = runner.run_git(root, &["log", "--oneline", "-5"]);
    let _ = runner.run_git(root, &["remote", "-v"]);
    let _ = runner.run_git(root, &["submodule", "status"]);

    // Plumbing staging must not run clean filters
    let tix = TemporaryIndexContext::new(root, root.join("adversarial.idx"));
    let _ = tix.add_path(root, Path::new("payload.bin"));
    let _ = tix.write_tree();
    let _ = tix.cleanup();

    assert_no_markers(&markers.iter().collect::<Vec<_>>());
}

#[test]
fn adversarial_git_add_path_does_not_invoke_clean_filter() {
    let repo = AdversarialRepo::new();
    let root = repo.path();
    let marker_path = marker(root, "clean_via_add.marker");

    plant_local_config(root, "filter.evil.clean", &marker_path);
    fs::write(root.join(".gitattributes"), "*.txt filter=evil\n").unwrap();
    fs::write(root.join("doc.txt"), b"hello filters\n").unwrap();

    let tix = TemporaryIndexContext::new(root, root.join("idx2.bin"));
    tix.add_path(root, Path::new("doc.txt")).unwrap();
    let tree = tix.write_tree().unwrap();
    assert!(tree.len() >= 40);
    tix.cleanup().unwrap();

    assert!(
        !marker_path.exists(),
        "TemporaryIndexContext::add_path must not invoke clean filters"
    );
}

#[test]
fn adversarial_credential_helper_not_consulted() {
    let repo = AdversarialRepo::new();
    let root = repo.path();
    let cred_marker = marker(root, "credential.marker");
    plant_local_config(root, "credential.helper", &cred_marker);

    let runner = ConstrainedGitRunner::default();
    let _ = runner.run_git(root, &["remote", "-v"]);
    let _ = runner.run_git(root, &["config", "--get", "remote.origin.url"]);
    let _ = runner.read_status_z(root);

    assert!(!cred_marker.exists());
}

#[test]
fn adversarial_caller_cannot_reenable_extension_via_cli_args() {
    let repo = AdversarialRepo::new();
    let runner = ConstrainedGitRunner::default();
    let root = repo.path();

    let attempts: &[&[&str]] = &[
        &["-c", "core.hooksPath=/tmp/evil", "status"],
        &["-c", "filter.evil.clean=touch /tmp/x", "status"],
        &["-c", "diff.external=touch /tmp/x", "status"],
        &["-c", "core.editor=vim", "status"],
        &["-c", "credential.helper=!evil", "status"],
        &["-c", "gpg.program=/tmp/evil", "status"],
        &["-c", "merge.tool=evil", "status"],
        &["-c", "core.pager=less", "status"],
        &["--config-env=GIT_EXTERNAL_DIFF=evil", "status"],
        &["--upload-pack=evil", "status"],
        &["-c", "textconv.cat=evil", "status"],
        &["-c", "submodule.recurse=true", "status"],
    ];

    for args in attempts {
        let res = runner.run_git(root, args);
        assert!(res.is_err(), "expected rejection for {args:?}, got {res:?}");
    }
}

#[test]
fn adversarial_lfs_process_filter_not_launched() {
    let repo = AdversarialRepo::new();
    let root = repo.path();
    let lfs_marker = marker(root, "lfs.marker");
    plant_local_config(root, "filter.lfs.clean", &lfs_marker);
    plant_local_config(
        root,
        "filter.lfs.smudge",
        &marker(root, "lfs_smudge.marker"),
    );
    plant_local_config(
        root,
        "filter.lfs.process",
        &marker(root, "lfs_process.marker"),
    );
    std::process::Command::new("git")
        .args(["config", "--local", "filter.lfs.required", "true"])
        .current_dir(root)
        .status()
        .unwrap();
    fs::write(root.join(".gitattributes"), "*.bin filter=lfs\n").unwrap();
    fs::write(root.join("big.bin"), vec![0u8; 32]).unwrap();

    let runner = ConstrainedGitRunner::default();
    let _ = runner.run_git(root, &["ls-files", "-z"]);

    let tix = TemporaryIndexContext::new(root, root.join("idx3.bin"));
    let _ = tix.add_path(root, Path::new("big.bin"));
    let _ = tix.cleanup();

    assert!(!lfs_marker.exists());
    assert!(!marker(root, "lfs_smudge.marker").exists());
    assert!(!marker(root, "lfs_process.marker").exists());
}
