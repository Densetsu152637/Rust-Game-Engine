use super::*;

/// A thin 64-bit little-endian Mach-O dylib with `name` as `LC_ID_DYLIB`.
fn fake_dylib(name: &str) -> Vec<u8> {
    let padded = (24 + name.len() + 1).div_ceil(8) * 8;
    let mut command = Vec::new();
    command.extend_from_slice(&0xdu32.to_le_bytes());
    command.extend_from_slice(&(padded as u32).to_le_bytes());
    command.extend_from_slice(&24u32.to_le_bytes());
    command.extend_from_slice(&[0; 12]);
    command.extend_from_slice(name.as_bytes());
    command.resize(padded, 0);
    let mut file = Vec::new();
    file.extend_from_slice(&0xfeed_facfu32.to_le_bytes());
    file.extend_from_slice(&[0; 12]);
    file.extend_from_slice(&1u32.to_le_bytes());
    file.extend_from_slice(&(padded as u32).to_le_bytes());
    file.extend_from_slice(&[0; 8]);
    file.extend_from_slice(&command);
    file
}

#[test]
fn install_name_is_read_from_thin_and_fat_dylibs() {
    let thin = fake_dylib("@loader_path/libsteam_api.dylib");
    assert_eq!(
        dylib_install_name(&thin).as_deref(),
        Some("@loader_path/libsteam_api.dylib")
    );
    // A fat file: header, one arch entry (offset 4096), payload there.
    let mut fat = Vec::new();
    fat.extend_from_slice(&0xcafe_babeu32.to_be_bytes());
    fat.extend_from_slice(&1u32.to_be_bytes());
    fat.extend_from_slice(&[0, 0, 0, 7, 0, 0, 0, 3]);
    fat.extend_from_slice(&4096u32.to_be_bytes());
    fat.extend_from_slice(&(thin.len() as u32).to_be_bytes());
    fat.extend_from_slice(&12u32.to_be_bytes());
    fat.resize(4096, 0);
    fat.extend_from_slice(&thin);
    assert_eq!(
        dylib_install_name(&fat).as_deref(),
        Some("@loader_path/libsteam_api.dylib")
    );
    assert_eq!(dylib_install_name(b"MZ not a macho"), None);
    assert_eq!(dylib_install_name(&thin[..40]), None);
    assert_eq!(dylib_install_name(&[]), None);
}

#[test]
fn steam_bundles_need_install_name_tool_and_an_ad_hoc_signature() {
    let tooling = |install_name_tool: Option<&str>, identity: Option<&str>| MacosTooling {
        lipo: "lipo".into(),
        xattr: "xattr".into(),
        codesign: "codesign".into(),
        install_name_tool: install_name_tool.map(PathBuf::from),
        sign_identity: identity.map(str::to_owned),
    };
    check_steam_bundle(&tooling(Some("int"), None), true).unwrap();
    // Plain bundles are never affected.
    check_steam_bundle(&tooling(None, Some("Developer ID")), false).unwrap();
    assert_eq!(
        code(check_steam_bundle(&tooling(None, None), true)),
        "tooling.app.tool_missing"
    );
    assert_eq!(
        code(check_steam_bundle(
            &tooling(Some("int"), Some("Developer ID")),
            true
        )),
        "tooling.app.steam_identity_unsupported"
    );
}

fn code<T>(result: Result<T>) -> String {
    result.err().expect("expected an error").diagnostics[0]
        .code
        .clone()
}

#[test]
fn plist_holds_the_required_keys_in_a_fixed_order() {
    let plist = info_plist(
        "first-project",
        "First Project",
        "local.engine.first-project",
    );
    assert!(plist.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist"));
    assert!(plist.ends_with("</dict>\n</plist>\n"));
    for pair in [
        ("CFBundleExecutable", "runtime"),
        ("CFBundleIdentifier", "local.engine.first-project"),
        ("CFBundleName", "First Project"),
        ("CFBundleDisplayName", "First Project"),
        ("CFBundleShortVersionString", "0.1.0"),
        ("CFBundleVersion", "1"),
        ("CFBundlePackageType", "APPL"),
        ("CFBundleIconFile", "first-project.icns"),
        ("LSMinimumSystemVersion", "11.0"),
        ("LSApplicationCategoryType", "public.app-category.games"),
    ] {
        assert!(
            plist.contains(&format!(
                "<key>{}</key>\n\t<string>{}</string>",
                pair.0, pair.1
            )),
            "{pair:?}: {plist}"
        );
    }
    assert!(plist.contains("<key>NSHighResolutionCapable</key>\n\t<true/>"));
    assert_eq!(
        plist,
        info_plist(
            "first-project",
            "First Project",
            "local.engine.first-project"
        )
    );
}

#[test]
fn plist_escapes_values_and_shortens_the_bundle_name() {
    let plist = info_plist("a", "A & <B> \"C\" 'D'\u{1}\nE", "x.y");
    assert!(
        plist.contains("<string>A &amp; &lt;B&gt; &quot;C&quot; &apos;D&apos;  E</string>"),
        "{plist}"
    );
    assert!(!plist.contains('\u{1}'));
    // Name: fewer than 16 characters; display name keeps the whole text.
    let plist = info_plist("x", "Extremely Long Project Name", "x.y");
    assert!(plist.contains("<key>CFBundleName</key>\n\t<string>Extremely Long</string>"));
    assert!(plist.contains("<string>Extremely Long Project Name</string>"));
    // A space left at the end by the cut is dropped.
    let plist = info_plist("x", "12345678901234 tail", "x.y");
    assert!(plist.contains("<key>CFBundleName</key>\n\t<string>12345678901234</string>"));
    assert_eq!(xml_escape("a\u{FFFE}b\u{FFFF}c"), "a b c");
    // A blank name falls back to the id.
    let plist = info_plist("game", "  ", "x.y");
    assert!(plist.contains("<key>CFBundleDisplayName</key>\n\t<string>game</string>"));
    assert_eq!(xml_escape("日本語 é"), "日本語 é");
}

#[test]
fn bundle_identifiers_default_from_the_sanitised_name_and_validate_overrides() {
    assert_eq!(
        bundle_identifier("First Project", None).unwrap(),
        "local.engine.first-project"
    );
    assert_eq!(
        bundle_identifier("日本語", None).unwrap(),
        "local.engine.game"
    );
    assert_eq!(
        bundle_identifier("x", Some("com.Studio-1.Game2")).unwrap(),
        "com.Studio-1.Game2"
    );
    for bad in [
        "",
        "single",
        ".a.b",
        "a..b",
        "a.b.",
        "a.-b",
        "a.b-",
        "a.b_c",
        "a.b c",
        "a.é",
        &format!("a.{}", "b".repeat(254)),
    ] {
        assert_eq!(
            code(bundle_identifier("x", Some(bad))),
            "tooling.app.bundle_id_invalid",
            "{bad:?}"
        );
    }
    // Every default is itself valid.
    for name in ["", "---", "A--B", "9 lives", &"z".repeat(300)] {
        validate_bundle_id(&bundle_identifier(name, None).unwrap()).unwrap();
    }
}

#[test]
fn icns_has_the_header_one_ic08_entry_and_the_png_unchanged() {
    let png = default_icon().unwrap();
    let bytes = default_icns().unwrap();
    assert_eq!(&bytes[..4], b"icns");
    assert_eq!(
        u32::from_be_bytes(bytes[4..8].try_into().unwrap()) as usize,
        bytes.len()
    );
    assert_eq!(&bytes[8..12], b"ic08");
    let entry = u32::from_be_bytes(bytes[12..16].try_into().unwrap()) as usize;
    assert_eq!(entry, png.len() + 8);
    assert_eq!(bytes.len(), 8 + entry);
    assert_eq!(&bytes[16..], &png[..]);
    assert_eq!(bytes, default_icns().unwrap());
    // A 256x256 PNG, as ic08 requires.
    let decoded = image::load_from_memory(&bytes[16..]).unwrap();
    assert_eq!((decoded.width(), decoded.height()), (256, 256));
}

#[test]
fn destination_must_end_in_app_and_name_something() {
    assert_eq!(
        bundle_file_stem(Path::new("dist/My Game.app")).unwrap(),
        "My Game"
    );
    assert_eq!(bundle_file_stem(Path::new("GAME.APP")).unwrap(), "GAME");
    for bad in [
        "game",
        "dist/game.zip",
        ".app",
        "..app",
        "...app",
        "a/.app",
        "game.app.bak",
    ] {
        assert_eq!(
            code(bundle_file_stem(Path::new(bad))),
            "tooling.destination.invalid",
            "{bad}"
        );
    }
}

#[test]
fn resolve_checks_host_then_tools_then_identity() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(temp.path().join("lipo"), "").unwrap();
    let path = std::env::join_paths([temp.path()]).unwrap();
    assert_eq!(
        code(MacosTooling::resolve(false, Some(path.as_os_str()), None)),
        "tooling.app.unsupported_host"
    );
    assert_eq!(
        code(MacosTooling::resolve(true, None, None)),
        "tooling.app.tool_missing"
    );
    // codesign is still missing.
    assert_eq!(
        code(MacosTooling::resolve(true, Some(path.as_os_str()), None)),
        "tooling.app.tool_missing"
    );
    fs::write(temp.path().join("codesign"), "").unwrap();
    // xattr is still missing.
    assert_eq!(
        code(MacosTooling::resolve(true, Some(path.as_os_str()), None)),
        "tooling.app.tool_missing"
    );
    fs::write(temp.path().join("xattr"), "").unwrap();
    let tooling = MacosTooling::resolve(true, Some(path.as_os_str()), None).unwrap();
    assert_eq!(tooling.lipo, temp.path().join("lipo"));
    assert_eq!(tooling.sign_identity, None);
    // An empty identity counts as unset.
    let tooling =
        MacosTooling::resolve(true, Some(path.as_os_str()), Some(OsStr::new(""))).unwrap();
    assert_eq!(tooling.sign_identity, None);
    let tooling = MacosTooling::resolve(
        true,
        Some(path.as_os_str()),
        Some(OsStr::new("Developer ID Application: A (TEAM)")),
    )
    .unwrap();
    assert_eq!(
        tooling.sign_identity.as_deref(),
        Some("Developer ID Application: A (TEAM)")
    );
}

#[test]
fn codesign_arguments_are_ad_hoc_without_timestamp_or_identity_with_hardened_runtime() {
    let text = |identity| {
        codesign_arguments(identity)
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(text(None), ["--force", "--sign", "-", "--timestamp=none"]);
    assert_eq!(
        text(Some("ID")),
        [
            "--force",
            "--sign",
            "ID",
            "--options",
            "runtime",
            "--timestamp"
        ]
    );
    assert!(!text(None).contains(&"--deep".to_owned()));
}
