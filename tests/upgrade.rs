//! Guard full installations, in-place upgrades and Windows shell integration.
//! These checks inspect NSIS source, they do not execute the installer.
use sha2::{Digest, Sha256};

const SCRIPT: &str = include_str!("../packaging/setup.nsi");

#[test]
fn installer_does_not_gate_setup_on_a_previous_version() {
    assert!(SCRIPT
        .lines()
        .any(|line| line == format!("!define VERSION \"{}\"", env!("CARGO_PKG_VERSION"))));
    for line in SCRIPT
        .lines()
        .map(str::trim)
        .filter(|l| !l.starts_with(';'))
    {
        assert!(!line.contains("PriorVersion"));
        if line.contains("DisplayVersion") {
            assert!(
                line.starts_with("WriteRegStr "),
                "DisplayVersion must be informational only"
            );
        }
    }
    let init = SCRIPT
        .split_once("Function .onInit")
        .unwrap()
        .1
        .split_once("FunctionEnd")
        .unwrap()
        .0;
    assert!(!init.contains("${VERSION}"));
    assert!(init.contains(r#"StrCpy $PreviousExe """#));
    assert!(init.contains(r#"StrCmp $2 "" ok unknown"#));
    assert!(init.contains(r#"StrCpy $NativeUpgrade "yes""#));
}

#[test]
fn full_setup_embeds_the_client_and_both_network_engines() {
    let payload = SCRIPT
        .lines()
        .map(str::trim)
        .skip_while(|line| *line != "Section")
        .take_while(|line| *line != "SectionEnd");
    for filename in [
        "SimpleVPN.exe",
        "core/sing-box.exe",
        "core/libcronet.dll",
        "core/xray.exe",
    ] {
        let source = format!(r#""${{BUILD}}/{filename}""#);
        assert!(
            payload
                .clone()
                .any(|line| line.starts_with("File ") && line.ends_with(&source)),
            "full installer must contain {filename}"
        );
    }
}

#[test]
fn shell_icon_is_keyed_to_the_current_artwork_and_embedded_in_program_files() {
    let digest = format!("{:x}", Sha256::digest(include_bytes!("../app.ico")));
    let define = format!(r#"!define SHELL_ICON "${{APP}}-{}.ico""#, &digest[..12]);
    assert!(
        SCRIPT.lines().any(|line| line == define),
        "update SHELL_ICON to match app.ico so Explorer uses a new cache key"
    );
    let script = SCRIPT.replace("\r\n", "\n");
    let install = script
        .split_once("\nSection\n")
        .unwrap()
        .1
        .split_once("SectionEnd")
        .unwrap()
        .0;
    let (before, after) = install
        .split_once(r#"File "/oname=${SHELL_ICON}" "../app.ico""#)
        .unwrap();
    assert_eq!(
        before
            .lines()
            .map(str::trim)
            .rfind(|l| l.starts_with("SetOutPath ")),
        Some(r#"SetOutPath "$INSTDIR""#)
    );
    assert!(after.contains(r#""DisplayIcon" '"$INSTDIR\${SHELL_ICON}",0'"#));
    assert!(SCRIPT
        .contains(r#"Software\Classes\${SCHEME}\DefaultIcon" "" '"$INSTDIR\${SHELL_ICON}",0'"#));
}

#[test]
fn managed_shortcuts_use_the_new_icon_without_changing_their_actions() {
    let shortcut = SCRIPT
        .split_once("!macro AppShortcut LINK ARGS")
        .unwrap()
        .1
        .split_once("!macroend")
        .unwrap()
        .0;
    let (_, after_write) = shortcut.split_once(
        r#"CreateShortcut "${LINK}" "$INSTDIR\${APP}.exe" "${ARGS}" "$INSTDIR\${SHELL_ICON}" 0"#,
    ).unwrap();
    assert!(after_write.contains(r#"SHChangeNotify(i r1, i 0x3005, w "${LINK}", p 0)"#));
    let links: Vec<_> = SCRIPT
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with("!insertmacro AppShortcut "))
        .collect();
    assert_eq!(
        links,
        [
            r#"!insertmacro AppShortcut "$SMPROGRAMS\${APP}.lnk" """#,
            r#"!insertmacro AppShortcut "$SMPROGRAMS\${RECOVERY_SHORTCUT}" "--recover-network""#,
            r#"!insertmacro AppShortcut "$DESKTOP\${APP}.lnk" """#,
        ]
    );
}
