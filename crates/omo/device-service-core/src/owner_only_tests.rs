use std::path::Path;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde_json::json;

use super::{OwnerOnlyEntry, OwnerOnlyVerified, encoded_command, verify_windows_result};
use crate::local_api::access::EntryKind;

#[test]
fn powershell_command_preserves_utf16_script_bytes() {
    let script = "A계\n";
    let bytes = STANDARD.decode(encoded_command(script)).expect("base64");
    assert_eq!(bytes, [0x41, 0x00, 0xc4, 0xac, 0x0a, 0x00]);
}

#[cfg(unix)]
#[test]
fn posix_owner_only_restricts_entries_and_refuses_symlinks() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let home = tempfile::tempdir().expect("temporary directory");
    let dir = home.path().join("account");
    std::fs::create_dir(&dir).expect("directory");
    let file = dir.join("credential");
    std::fs::write(&file, "secret").expect("credential");
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).expect("mode");
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).expect("mode");
    super::protect_owner_only(&[
        OwnerOnlyEntry {
            path: &dir,
            kind: EntryKind::Dir,
        },
        OwnerOnlyEntry {
            path: &file,
            kind: EntryKind::File,
        },
    ])
    .expect("protect");
    assert_eq!(
        std::fs::metadata(&dir).expect("dir").permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(
        std::fs::metadata(&file).expect("file").permissions().mode() & 0o777,
        0o600
    );
    let link = home.path().join("link");
    symlink(&file, &link).expect("symlink");
    assert!(
        super::protect_owner_only(&[OwnerOnlyEntry {
            path: &link,
            kind: EntryKind::File,
        }])
        .is_err()
    );
}

#[cfg(windows)]
#[test]
fn windows_owner_only_applies_and_verifies_directory_and_file() {
    let home = tempfile::tempdir().expect("temporary directory");
    let dir = home.path().join("account 상태");
    std::fs::create_dir(&dir).expect("directory");
    let file = dir.join("credential");
    std::fs::write(&file, "secret").expect("credential");
    for (path, grant) in [
        (dir.as_path(), "*S-1-1-0:(OI)(CI)(R)"),
        (file.as_path(), "*S-1-1-0:(R)"),
    ] {
        let status = std::process::Command::new("icacls.exe")
            .arg(path)
            .args(["/grant", grant])
            .status()
            .expect("grant extra access");
        assert!(status.success(), "grant extra access");
    }
    let verified = super::protect_owner_only(&[
        OwnerOnlyEntry {
            path: &dir,
            kind: EntryKind::Dir,
        },
        OwnerOnlyEntry {
            path: &file,
            kind: EntryKind::File,
        },
    ])
    .expect("protect");
    assert!(matches!(
        verified,
        OwnerOnlyVerified::Windows { sid, account } if !sid.is_empty() && !account.is_empty()
    ));
}

#[test]
fn windows_readback_requires_exact_order_and_no_extra_ace() {
    let entries = [
        OwnerOnlyEntry {
            path: Path::new("dir"),
            kind: EntryKind::Dir,
        },
        OwnerOnlyEntry {
            path: Path::new("file"),
            kind: EntryKind::File,
        },
    ];
    let valid = json!({
        "sid": "S-1-5-21-1000-500",
        "account": "HOST\\user",
        "token": "O:LA",
        "entries": [
            { "index": 0, "sddl": "O:LAD:PAI(A;OICI;FA;;;LA)" },
            { "index": 1, "sddl": "O:S-1-5-21-1000-500D:PAI(A;;FA;;;S-1-5-21-1000-500)" }
        ]
    });
    assert_eq!(
        verify_windows_result(&entries, &valid).expect("verified identity"),
        OwnerOnlyVerified::Windows {
            sid: "S-1-5-21-1000-500".into(),
            account: "HOST\\user".into(),
        }
    );
    let mut swapped = valid.clone();
    swapped["entries"][0]["index"] = json!(1);
    assert!(verify_windows_result(&entries, &swapped).is_err());
    let mut extra = valid.clone();
    extra["entries"][1]["sddl"] = json!("O:LAD:PAI(A;;FA;;;LA)(A;;FA;;;WD)");
    assert!(verify_windows_result(&entries, &extra).is_err());
    let mut missing = valid;
    missing["entries"].as_array_mut().expect("rows").pop();
    assert!(verify_windows_result(&entries, &missing).is_err());
}

#[test]
fn windows_readback_rejects_an_unrelated_owner_or_broad_alias() {
    let entries = [OwnerOnlyEntry {
        path: Path::new("file"),
        kind: EntryKind::File,
    }];
    let valid = json!({
        "sid": "S-1-5-21-1000-500",
        "account": "HOST\\user",
        "token": "O:LA",
        "entries": [{ "index": 0, "sddl": "O:LAD:PAI(A;;FA;;;LA)" }]
    });
    for bad in [
        json!("O:S-1-5-21-999D:PAI(A;;FA;;;LA)"),
        json!("O:LAD:PAI(A;OICI;FA;;;LA)"),
        json!("O:LAD:AI(A;;FA;;;LA)"),
    ] {
        let mut output = valid.clone();
        output["entries"][0]["sddl"] = bad;
        assert!(verify_windows_result(&entries, &output).is_err());
    }
    let mut mixed = valid.clone();
    mixed["entries"][0]["sddl"] = json!("O:S-1-5-21-1000-500D:PAI(A;;FA;;;LA)");
    assert!(verify_windows_result(&entries, &mixed).is_ok());
    let mut invalid_sid = valid.clone();
    invalid_sid["sid"] = json!("not-a-sid");
    assert!(verify_windows_result(&entries, &invalid_sid).is_err());
    let mut broad = valid;
    broad["token"] = json!("O:WD");
    broad["entries"][0]["sddl"] = json!("O:WDD:PAI(A;;FA;;;WD)");
    assert!(verify_windows_result(&entries, &broad).is_err());
}

#[cfg(windows)]
#[test]
fn windows_owner_only_rejects_wrong_kind_and_junction_without_changing_target() {
    let home = tempfile::tempdir().expect("temporary directory");
    let target = home.path().join("target");
    let junction = home.path().join("junction");
    std::fs::create_dir(&target).expect("target directory");
    let child = target.join("child");
    std::fs::write(&child, b"secret").expect("target file");
    let created = std::process::Command::new("cmd.exe")
        .args(["/C", "mklink", "/J"])
        .arg(&junction)
        .arg(&target)
        .output()
        .expect("create junction");
    assert!(created.status.success(), "create junction");
    let acl = |path: &Path| {
        let output = std::process::Command::new("icacls.exe")
            .arg(path)
            .output()
            .expect("read target ACL");
        assert!(output.status.success(), "read target ACL");
        output.stdout
    };
    let before = acl(&target);
    let child_before = acl(&child);
    assert!(
        super::protect_owner_only(&[OwnerOnlyEntry {
            path: &junction,
            kind: EntryKind::Dir,
        }])
        .is_err()
    );
    assert_eq!(acl(&target), before);
    let through_junction = junction.join("child");
    assert!(
        super::protect_owner_only(&[OwnerOnlyEntry {
            path: &through_junction,
            kind: EntryKind::File,
        }])
        .is_err()
    );
    assert_eq!(acl(&target), before);
    assert_eq!(acl(&child), child_before);
    assert!(
        super::protect_owner_only(&[OwnerOnlyEntry {
            path: &target,
            kind: EntryKind::File,
        }])
        .is_err()
    );
    assert_eq!(acl(&target), before);
}
