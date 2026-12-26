//! Guard the two packaging properties that let users skip any older release.
//! These checks inspect NSIS source, they do not execute the installer.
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
