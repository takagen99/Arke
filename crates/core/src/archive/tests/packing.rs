// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! New archives as "Compress to…" makes them: zip or 7z, at each level, with a password or
//! without; each extracts again to what it was made from, and only with its password.
//!
//! The tests that encrypt are ignored: a test process that writes encrypted files is what
//! anti-ransomware tools quarantine (see `formats.rs`). Run them on purpose, on a machine that
//! allows it: `cargo test -p arke-core packing -- --ignored`.

use super::tree::{paths, try_tree};
use super::*;

const PASSWORD: &str = "kőrte-🍐-pear";

/// A folder with a file, a subfolder, an empty folder and an empty file, a name outside ASCII and
/// something big enough for more than one read. Returns its path.
fn project(sb: &Sandbox) -> PathBuf {
    let src = sb.0.join("project");
    fs::create_dir_all(src.join("sub")).unwrap();
    fs::create_dir_all(src.join("empty")).unwrap();
    fs::write(src.join("a.txt"), "aaa").unwrap();
    fs::write(src.join("sub").join("中文.md"), "# Title").unwrap();
    fs::write(src.join("nothing.txt"), "").unwrap();
    let big: Vec<u8> = (0..600_000_u32).map(|i| (i % 251) as u8).collect();
    fs::write(src.join("big.bin"), big).unwrap();
    src
}

const PATHS: [&str; 7] = [
    "project/",
    "project/a.txt",
    "project/big.bin",
    "project/empty/",
    "project/nothing.txt",
    "project/sub/",
    "project/sub/中文.md",
];

fn make(sb: &Sandbox, src: &Path, name: &str, packing: Packing<'_>) -> PathBuf {
    let dest = sb.0.join(name);
    let cancel = AtomicBool::new(false);
    let opts = CompressOptions {
        cancel: &cancel,
        progress: &|_| {},
        local_time: &fixed_local_time,
        packing,
    };
    let summary = compress(&[src.to_path_buf()], &dest, &opts).unwrap();
    assert_eq!(
        (
            summary.files,
            summary.dirs,
            summary.skipped,
            summary.cancelled
        ),
        (4, 3, 0, false),
        "{name}"
    );
    assert!(dest.exists(), "{name}");
    assert!(!sb.0.join(format!("{name}.partial")).exists(), "{name}");
    dest
}

/// Extracts `archive` into a new folder with `password`.
fn unpack(sb: &Sandbox, archive: &Path, password: Option<&str>) -> Result<PathBuf, ArchiveError> {
    let name = archive.file_name().unwrap().to_string_lossy().into_owned();
    let out =
        sb.0.join(format!("out-{name}-{}", password.unwrap_or("none").len()));
    let cancel = AtomicBool::new(false);
    let opts = ExtractOptions {
        password,
        ..opts(&cancel, &|_| {})
    };
    extract(archive, &out, archive_kind(&name).unwrap(), &opts).map(|_| out)
}

/// What `out` holds is what `src` held.
fn same_as(src: &Path, out: &Path) {
    let back = out.join("project");
    for file in ["a.txt", "big.bin", "nothing.txt", "sub/中文.md"] {
        assert_eq!(
            fs::read(back.join(file)).unwrap(),
            fs::read(src.join(file)).unwrap(),
            "{file}"
        );
    }
    assert!(back.join("empty").is_dir());
}

#[test]
fn every_format_and_level_round_trips() {
    let sb = Sandbox::new("packing-levels");
    let src = project(&sb);
    for format in [ArchiveFormat::Zip, ArchiveFormat::SevenZip] {
        for level in [
            CompressLevel::Fast,
            CompressLevel::Normal,
            CompressLevel::Smallest,
        ] {
            let name = format!("{level:?}.{}", format.extension());
            let packing = Packing {
                format,
                level,
                ..Packing::default()
            };
            let archive = make(&sb, &src, &name, packing);
            let tree = try_tree(&archive, None).unwrap();
            assert_eq!(paths(&tree), PATHS, "{name}");
            same_as(&src, &unpack(&sb, &archive, None).unwrap());
        }
    }
}

/// ZipCrypto, AES-256 and a 7z: none extracts without the password or with a wrong one.
#[test]
#[ignore = "encrypts, which anti-ransomware tools quarantine; run with --ignored"]
fn a_password_is_needed_and_checked() {
    let sb = Sandbox::new("packing-password");
    let src = project(&sb);
    let kinds = [
        (
            "crypto.zip",
            ArchiveFormat::Zip,
            ZipEncryption::ZipCrypto,
            false,
        ),
        ("aes.zip", ArchiveFormat::Zip, ZipEncryption::Aes256, false),
        (
            "open.7z",
            ArchiveFormat::SevenZip,
            ZipEncryption::default(),
            false,
        ),
        (
            "hidden.7z",
            ArchiveFormat::SevenZip,
            ZipEncryption::default(),
            true,
        ),
    ];
    for (name, format, zip_encryption, hide_names) in kinds {
        let packing = Packing {
            format,
            password: Some(PASSWORD),
            zip_encryption,
            hide_names,
            ..Packing::default()
        };
        let archive = make(&sb, &src, name, packing);
        let err = unpack(&sb, &archive, None).unwrap_err();
        assert!(matches!(err, ArchiveError::Encrypted), "{name}: {err:?}");
        let err = unpack(&sb, &archive, Some("not it")).unwrap_err();
        assert!(
            matches!(err, ArchiveError::WrongPassword),
            "{name}: {err:?}"
        );
        same_as(&src, &unpack(&sb, &archive, Some(PASSWORD)).unwrap());
        // The names show without the password, unless they are hidden too.
        match try_tree(&archive, None) {
            Ok(tree) => {
                assert!(!hide_names, "{name}: names shown");
                assert_eq!(paths(&tree), PATHS, "{name}");
            }
            Err(err) => {
                assert!(hide_names, "{name}: {err:?}");
                assert!(matches!(err, ArchiveError::Encrypted), "{name}: {err:?}");
            }
        }
        assert_eq!(paths(&try_tree(&archive, Some(PASSWORD)).unwrap()), PATHS);
    }
}

/// The zip's entries are encrypted with the method asked for: AES-256 or ZipCrypto.
#[test]
#[ignore = "encrypts, which anti-ransomware tools quarantine; run with --ignored"]
fn a_zip_is_encrypted_as_asked() {
    let sb = Sandbox::new("packing-zip-method");
    let src = project(&sb);
    for (name, zip_encryption, aes) in [
        ("crypto.zip", ZipEncryption::ZipCrypto, false),
        ("aes.zip", ZipEncryption::Aes256, true),
    ] {
        let packing = Packing {
            password: Some(PASSWORD),
            zip_encryption,
            ..Packing::default()
        };
        let archive = make(&sb, &src, name, packing);
        let mut zip = zip::ZipArchive::new(File::open(&archive).unwrap()).unwrap();
        let index = zip.index_for_name("project/a.txt").unwrap();
        assert!(zip.by_index_raw(index).unwrap().encrypted(), "{name}");
        // Only an AES entry has a salt and a key check of its own.
        let salt = zip.get_aes_verification_key_and_salt(index).unwrap();
        assert_eq!(salt.is_some(), aes, "{name}");
    }
}

/// An empty password is no password.
#[test]
fn an_empty_password_encrypts_nothing() {
    let sb = Sandbox::new("packing-empty-password");
    let src = project(&sb);
    for name in ["empty.zip", "empty.7z"] {
        let format = if name.ends_with("7z") {
            ArchiveFormat::SevenZip
        } else {
            ArchiveFormat::Zip
        };
        let packing = Packing {
            format,
            password: Some(""),
            hide_names: true,
            ..Packing::default()
        };
        let archive = make(&sb, &src, name, packing);
        same_as(&src, &unpack(&sb, &archive, None).unwrap());
    }
}
