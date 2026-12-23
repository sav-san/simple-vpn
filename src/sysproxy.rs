//! Own the interactive user's WinINet proxy only while the matching local
//! listener is active. Never run these operations in the SYSTEM service.
const CONFLICT: &str =
    "Параметры прокси Windows изменены вне SimpleVPN. Проверьте их и переподключитесь.";
const BACKUP: &str =
    "Не удалось сохранить или прочитать резервную копию параметров прокси Windows.";
const SYSTEM: &str =
    "Не удалось применить параметры прокси Windows. Проверьте ограничения системы.";
type Result<T> = std::result::Result<T, String>;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Profile {
    flags: u32,
    server: String,
    bypass: String,
}
impl Profile {
    fn local(port: u16) -> Self {
        Self {
            flags: 3, // PROXY_TYPE_DIRECT | PROXY_TYPE_PROXY
            server: format!("127.0.0.1:{port}"),
            bypass: "localhost;127.0.0.1;[::1]".into(),
        }
    }

    fn validate(&self) -> Result<()> {
        // Only DIRECT, PROXY, AUTO_PROXY_URL and AUTO_DETECT are defined.
        if self.flags & !15 != 0
            || [self.server.as_str(), self.bypass.as_str()]
                .iter()
                .any(|s| s.encode_utf16().count() > 32767 || s.contains(['\0', '\r', '\n']))
        {
            return Err(BACKUP.into());
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Backup {
    original: Profile,
    port: u16,
    // Both ports must be recoverable if the watcher dies while the proxy
    // moves to a new port. Discard the previous one after read-back.
    previous: Option<u16>,
}
impl Backup {
    fn encode(&self) -> Result<Vec<u8>> {
        let p = &self.original;
        p.validate()?;
        serde_json::to_vec(&(1u8, p.flags, &p.server, &p.bypass, self.port, self.previous))
            .map_err(|_| BACKUP.into())
    }
    fn decode(bytes: &[u8]) -> Result<Self> {
        let (version, flags, server, bypass, port, previous): (
            u8,
            u32,
            String,
            String,
            u16,
            Option<u16>,
        ) = serde_json::from_slice(bytes).map_err(|_| BACKUP)?;
        if version != 1 || port < 1024 || previous.is_some_and(|p| p < 1024) {
            return Err(BACKUP.into());
        }
        let original = Profile {
            flags,
            server,
            bypass,
        };
        original.validate()?;
        Ok(Self {
            original,
            port,
            previous,
        })
    }
    fn owned_port(&self, current: &Profile) -> Option<u16> {
        [Some(self.port), self.previous]
            .into_iter()
            .flatten()
            .find(|port| current == &Profile::local(*port))
    }
}

trait Backend {
    fn current(&self) -> Result<Profile>;
    fn apply(&mut self, profile: &Profile) -> Result<()>;
    fn notify(&mut self) -> Result<()>;
    fn load(&self) -> Result<Option<Backup>>;
    fn save(&mut self, backup: Option<&Backup>) -> Result<()>;
}

#[derive(Default)]
pub struct Manager {
    backup: Option<Backup>,
    retry_from: Option<Profile>,
    notify_pending: bool,
    conflict: bool,
}
impl Manager {
    pub fn new() -> Self {
        Self::default()
    }

    fn remember(&mut self, os: &mut impl Backend, backup: Option<Backup>) -> Result<()> {
        if backup != self.backup {
            os.save(backup.as_ref())?;
            self.backup = backup;
        }
        Ok(())
    }

    fn reconcile(&mut self, os: &mut impl Backend, port: Option<u16>) -> Result<()> {
        if port.is_some_and(|p| p < 1024) {
            return Err(SYSTEM.into());
        }
        if port.is_none() {
            self.conflict = false;
        }
        if self.conflict {
            return Err(CONFLICT.into());
        }
        if self.backup.is_none() {
            self.backup = os.load()?;
        }
        if self.backup.is_none() && port.is_none() {
            return Ok(());
        }
        let current = os.current()?;
        let mut original = match &self.backup {
            None => current.clone(),
            Some(b) => b.original.clone(),
        };
        let mut owned = self.backup.as_ref().and_then(|b| b.owned_port(&current));
        // A user can edit just the exclusions while we're connected. Respect
        // those edits, but don't leave a dead localhost proxy after shutdown.
        if port.is_none() && owned.is_none() {
            if let Some(b) = self.backup.as_ref() {
                let mut probe = current.clone();
                probe.bypass = Profile::local(b.port).bypass;
                owned = b.owned_port(&probe);
                if owned.is_some() {
                    original.bypass = current.bypass.clone();
                }
            }
        }
        let next = port.map(Profile::local).unwrap_or_else(|| original.clone());
        // A failed broadcast must not block restoring the user's proxy.
        if self.notify_pending && current == next {
            os.notify()?;
            self.notify_pending = false;
        }
        if self.backup.is_some() && owned.is_none() && self.retry_from.as_ref() != Some(&current) {
            // The user or another client changed the proxy. Do not silently
            // take it back on the next poll, even if the server port changed.
            if port.is_none() {
                self.remember(os, None)?;
                self.retry_from = None;
                if current == original {
                    return Ok(());
                }
            } else {
                self.conflict = true;
            }
            return Err(CONFLICT.into());
        }
        if port.is_some() && next == original {
            self.conflict = true;
            return Err(CONFLICT.into());
        }
        if current != next {
            if let Some(port) = port {
                self.remember(
                    os,
                    Some(Backup {
                        original: original.clone(),
                        port,
                        previous: owned,
                    }),
                )?;
            }
            // A DPAPI or disk operation can take time. Recheck ownership
            // immediately before changing WinINet, including on restoration.
            self.retry_from = Some(current.clone());
            if os.current()? != current {
                self.retry_from = None;
                self.conflict = true;
                return Err(CONFLICT.into());
            }
            os.apply(&next)?;
            self.notify_pending = true;
            os.notify()?;
            self.notify_pending = false;
            if os.current()? != next {
                return Err(SYSTEM.into());
            }
        }
        self.retry_from = None;
        self.remember(
            os,
            port.map(|port| Backup {
                original,
                port,
                previous: None,
            }),
        )
    }
}

#[cfg(windows)]
pub use win::has_backup;

#[cfg(windows)]
mod win {
    use super::*;
    use std::{
        fs,
        io::{Read, Write},
        mem::size_of,
        path::PathBuf,
        ptr::{null, null_mut},
    };
    use windows_sys::{
        w,
        Win32::{
            Foundation::{
                CloseHandle, GlobalFree, LocalFree, ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND,
                ERROR_SUCCESS,
            },
            Networking::WinInet::*,
            Security::{
                Cryptography::{
                    CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN,
                    CRYPT_INTEGER_BLOB,
                },
                GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY,
            },
            System::{
                Registry::*,
                Threading::{GetCurrentProcess, OpenProcessToken},
            },
        },
    };

    const ELEVATION: &str =
        "Отключите VPN, закройте SimpleVPN через трей и запустите без прав администратора.";
    const MAX_BACKUP: u64 = 512 * 1024;

    struct Windows(PathBuf);
    fn path() -> Option<PathBuf> {
        Some(
            PathBuf::from(std::env::var_os("LOCALAPPDATA")?)
                .join("SimpleVPN")
                .join("proxy-v1.dat"),
        )
    }
    pub fn has_backup() -> bool {
        path().is_some_and(|p| p.try_exists().unwrap_or(true))
    }
    impl Manager {
        pub fn sync(&mut self, port: Option<u16>) -> Result<()> {
            if port.is_none() && self.backup.is_none() && !has_backup() {
                self.conflict = false;
                return Ok(());
            }
            check_user()?;
            self.reconcile(&mut Windows(path().ok_or(BACKUP)?), port)
        }
    }

    fn check_user() -> Result<()> {
        // Per-user DPAPI protects the file from other users, not from an
        // unelevated process of the same user. Never consume it as admin.
        unsafe {
            let mut token = null_mut();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                return Err(ELEVATION.into());
            }
            let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
            let mut len = 0;
            let ok = GetTokenInformation(
                token,
                TokenElevation,
                (&raw mut elevation).cast(),
                size_of::<TOKEN_ELEVATION>() as u32,
                &mut len,
            );
            CloseHandle(token);
            if ok == 0 || elevation.TokenIsElevated != 0 {
                return Err(ELEVATION.into());
            }
            let mut enabled = 0u32;
            let code = RegGetValueW(
                HKEY_LOCAL_MACHINE,
                w!("Software\\Policies\\Microsoft\\Windows\\CurrentVersion\\Internet Settings"),
                w!("ProxySettingsPerUser"),
                RRF_RT_REG_DWORD,
                null_mut(),
                (&raw mut enabled).cast(),
                &mut 4u32,
            );
            match code {
                ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => Ok(()),
                ERROR_SUCCESS if enabled != 0 => Ok(()),
                _ => Err(
                    "Политика Windows не разрешает менять прокси для текущего пользователя.".into(),
                ),
            }
        }
    }

    fn protect(data: &mut [u8], encrypt: bool) -> Result<Vec<u8>> {
        let input = CRYPT_INTEGER_BLOB {
            cbData: data.len() as u32,
            pbData: data.as_mut_ptr(),
        };
        let mut out = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: null_mut(),
        };
        unsafe {
            let ok = if encrypt {
                CryptProtectData(
                    &input,
                    null(),
                    null(),
                    null(),
                    null(),
                    CRYPTPROTECT_UI_FORBIDDEN,
                    &mut out,
                )
            } else {
                CryptUnprotectData(
                    &input,
                    null_mut(),
                    null(),
                    null(),
                    null(),
                    CRYPTPROTECT_UI_FORBIDDEN,
                    &mut out,
                )
            };
            if ok == 0 || out.pbData.is_null() {
                return Err(BACKUP.into());
            }
            let bytes = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
            LocalFree(out.pbData.cast());
            Ok(bytes)
        }
    }

    type OptionW = INTERNET_PER_CONN_OPTIONW;
    type ValueW = INTERNET_PER_CONN_OPTIONW_0;
    type ListW = INTERNET_PER_CONN_OPTION_LISTW;
    fn options(flags: u32, flags_id: u32, server: *mut u16, bypass: *mut u16) -> [OptionW; 3] {
        // Never set AUTOCONFIG_URL. Its on/off bit is part of the flags.
        [
            OptionW {
                dwOption: flags_id,
                Value: ValueW { dwValue: flags },
            },
            OptionW {
                dwOption: INTERNET_PER_CONN_PROXY_SERVER,
                Value: ValueW { pszValue: server },
            },
            OptionW {
                dwOption: INTERNET_PER_CONN_PROXY_BYPASS,
                Value: ValueW { pszValue: bypass },
            },
        ]
    }
    fn list(options: &mut [OptionW]) -> ListW {
        ListW {
            dwSize: size_of::<ListW>() as u32,
            pszConnection: null_mut(), // default LAN connection
            dwOptionCount: options.len() as u32,
            dwOptionError: 0,
            pOptions: options.as_mut_ptr(),
        }
    }
    // WinINet allocates each string returned by a successful query with GlobalAlloc.
    unsafe fn take_string(p: *mut u16) -> Result<String> {
        if p.is_null() {
            return Ok(String::new());
        }
        let mut len = 0;
        while len < 32768 && *p.add(len) != 0 {
            len += 1;
        }
        let value = String::from_utf16(std::slice::from_raw_parts(p, len));
        GlobalFree(p.cast());
        value.map_err(|_| SYSTEM.into())
    }

    impl Backend for Windows {
        fn current(&self) -> Result<Profile> {
            // FLAGS_UI preserves the user's autodetect choice even if the
            // last network probe failed. Set operations require FLAGS.
            let mut opts = options(0, INTERNET_PER_CONN_FLAGS_UI, null_mut(), null_mut());
            let mut list = list(&mut opts);
            let mut len = list.dwSize;
            unsafe {
                if InternetQueryOptionW(
                    null(),
                    INTERNET_OPTION_PER_CONNECTION_OPTION,
                    (&raw mut list).cast(),
                    &mut len,
                ) == 0
                {
                    return Err(SYSTEM.into());
                }
                let server = take_string(opts[1].Value.pszValue);
                let bypass = take_string(opts[2].Value.pszValue);
                let profile = Profile {
                    flags: opts[0].Value.dwValue,
                    server: server?,
                    bypass: bypass?,
                };
                profile.validate()?;
                Ok(profile)
            }
        }

        fn apply(&mut self, profile: &Profile) -> Result<()> {
            let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<_>>();
            let mut server = wide(&profile.server);
            let mut bypass = wide(&profile.bypass);
            let mut opts = options(
                profile.flags,
                INTERNET_PER_CONN_FLAGS,
                server.as_mut_ptr(),
                bypass.as_mut_ptr(),
            );
            let mut list = list(&mut opts);
            unsafe {
                if InternetSetOptionW(
                    null(),
                    INTERNET_OPTION_PER_CONNECTION_OPTION,
                    (&raw mut list).cast(),
                    list.dwSize,
                ) == 0
                {
                    return Err(SYSTEM.into());
                }
            }
            Ok(())
        }

        fn notify(&mut self) -> Result<()> {
            unsafe {
                let changed =
                    InternetSetOptionW(null(), INTERNET_OPTION_SETTINGS_CHANGED, null(), 0);
                let refreshed = InternetSetOptionW(null(), INTERNET_OPTION_REFRESH, null(), 0);
                if changed == 0 || refreshed == 0 {
                    return Err(SYSTEM.into());
                }
            }
            Ok(())
        }

        fn load(&self) -> Result<Option<Backup>> {
            let f = match fs::File::open(&self.0) {
                Ok(f) => f,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                Err(_) => return Err(BACKUP.into()),
            };
            let mut bytes = vec![];
            f.take(MAX_BACKUP + 1)
                .read_to_end(&mut bytes)
                .map_err(|_| BACKUP)?;
            if bytes.len() as u64 > MAX_BACKUP || bytes.is_empty() {
                return Err(BACKUP.into());
            }
            Backup::decode(&protect(&mut bytes, false)?).map(Some)
        }

        fn save(&mut self, backup: Option<&Backup>) -> Result<()> {
            let Some(backup) = backup else {
                return match fs::remove_file(&self.0) {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(BACKUP.into()),
                    _ => Ok(()),
                };
            };
            let bytes = protect(&mut backup.encode()?, true)?;
            if bytes.len() as u64 > MAX_BACKUP {
                return Err(BACKUP.into());
            }
            fs::create_dir_all(self.0.parent().ok_or(BACKUP)?).map_err(|_| BACKUP)?;
            let tmp = self.0.with_extension(uuid::Uuid::new_v4().to_string());
            let mut f = fs::File::create_new(&tmp).map_err(|_| BACKUP)?;
            let saved = f.write_all(&bytes).and_then(|_| f.sync_all());
            drop(f);
            if saved.and_then(|_| fs::rename(&tmp, &self.0)).is_err() {
                let _ = fs::remove_file(&tmp);
                return Err(BACKUP.into());
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIRST: u16 = 49152;
    const SECOND: u16 = 50123;

    #[derive(Default)]
    struct Fake {
        profile: Option<Profile>,
        disk: Option<Vec<u8>>,
        writes: usize,
        broadcasts: usize,
        fail_save: bool,
        fail_apply: bool,
        fail_notify: bool,
        change_on_save: Option<Profile>,
    }

    fn original() -> Profile {
        Profile {
            flags: 1 | 2 | 4 | 8, // DIRECT, manual proxy, PAC, auto-detection
            server: "http=old.example:8080;https=secure.example:3128".into(),
            bypass: "<local>;*.example;сервер".into(),
        }
    }

    impl Backend for Fake {
        fn current(&self) -> Result<Profile> {
            Ok(self.profile.clone().unwrap_or_else(original))
        }
        fn apply(&mut self, profile: &Profile) -> Result<()> {
            if std::mem::take(&mut self.fail_apply) {
                return Err(SYSTEM.into());
            }
            assert!(self.disk.is_some(), "must snapshot before writing");
            self.writes += 1;
            self.profile = Some(profile.clone());
            Ok(())
        }
        fn notify(&mut self) -> Result<()> {
            if std::mem::take(&mut self.fail_notify) {
                return Err(SYSTEM.into());
            }
            self.broadcasts += 1;
            Ok(())
        }
        fn load(&self) -> Result<Option<Backup>> {
            self.disk.as_deref().map(Backup::decode).transpose()
        }
        fn save(&mut self, backup: Option<&Backup>) -> Result<()> {
            if std::mem::take(&mut self.fail_save) {
                return Err(BACKUP.into());
            }
            self.disk = backup.map(Backup::encode).transpose()?;
            if let Some(other) = self.change_on_save.take() {
                self.profile = Some(other);
            }
            Ok(())
        }
    }

    #[test]
    fn changing_ports_preserves_original_proxy_pac_and_autodetection_across_restart() {
        let mut os = Fake::default();
        let mut manager = Manager::new();
        manager.reconcile(&mut os, None).unwrap();
        for port in [FIRST, FIRST, SECOND] {
            manager.reconcile(&mut os, Some(port)).unwrap();
            let current = os.current().unwrap();
            assert_eq!(current.flags, 3);
            assert_eq!(current.server, format!("127.0.0.1:{port}"));
            assert!(current.bypass.contains("127.0.0.1"));
            let saved = os.load().unwrap().unwrap();
            assert_eq!(saved.original, original());
            assert_eq!((saved.port, saved.previous), (port, None));
        }
        let mut restarted = Manager::new();
        restarted.reconcile(&mut os, None).unwrap();
        restarted.reconcile(&mut os, None).unwrap();
        assert_eq!(os.current().unwrap(), original());
        assert!(os.disk.is_none());
        assert_eq!((os.writes, os.broadcasts), (3, 3));
    }

    #[test]
    fn crash_mid_switch_can_roll_back_either_port() {
        for after_write in [false, true] {
            let mut os = Fake::default();
            let mut manager = Manager::new();
            manager.reconcile(&mut os, Some(FIRST)).unwrap();
            os.fail_apply = !after_write;
            os.fail_notify = after_write;
            assert!(manager.reconcile(&mut os, Some(SECOND)).is_err());
            assert_eq!(os.load().unwrap().unwrap().previous, Some(FIRST));
            let port = if after_write { SECOND } else { FIRST };
            assert_eq!(os.current().unwrap(), Profile::local(port));
            Manager::new().reconcile(&mut os, None).unwrap();
            assert_eq!(os.current().unwrap(), original());
            assert!(os.disk.is_none());
        }
    }

    #[test]
    fn manual_changes_during_use_or_while_saving_never_get_overwritten() {
        for during_save in [false, true] {
            let mut os = Fake::default();
            let mut manager = Manager::new();
            let mut custom = original();
            custom.server = "new.example:8080".into();
            custom.bypass = "my.example".into();
            if during_save {
                os.change_on_save = Some(custom.clone());
            } else {
                manager.reconcile(&mut os, Some(FIRST)).unwrap();
                os.profile = Some(custom.clone());
            }
            let before = os.writes;
            for port in [Some(FIRST), Some(SECOND), None] {
                assert_eq!(manager.reconcile(&mut os, port).unwrap_err(), CONFLICT);
                assert_eq!(os.current().unwrap(), custom);
                assert_eq!(os.writes, before);
            }
            assert!(os.disk.is_none());
        }
    }

    #[test]
    fn keep_custom_exclusions_but_never_leave_the_stopped_proxy_in_windows() {
        let mut os = Fake::default();
        let mut manager = Manager::new();
        manager.reconcile(&mut os, Some(FIRST)).unwrap();
        os.profile.as_mut().unwrap().bypass = "edited.example".into();
        assert_eq!(
            manager.reconcile(&mut os, Some(FIRST)).unwrap_err(),
            CONFLICT
        );
        manager.reconcile(&mut os, None).unwrap();
        let mut expected = original();
        expected.bypass = "edited.example".into();
        assert_eq!(os.current().unwrap(), expected);
        assert!(os.disk.is_none());
    }

    #[test]
    fn transient_errors_are_retryable_without_repeating_successful_writes() {
        for after_write in [false, true] {
            let mut os = Fake::default();
            let mut manager = Manager::new();
            for port in [Some(FIRST), None] {
                os.fail_apply = !after_write;
                os.fail_notify = after_write;
                assert_eq!(manager.reconcile(&mut os, port).unwrap_err(), SYSTEM);
                assert!(os.disk.is_some());
                manager.reconcile(&mut os, port).unwrap();
                assert_eq!(
                    os.current().unwrap(),
                    port.map(Profile::local).unwrap_or_else(original)
                );
            }
            assert_eq!((os.writes, os.broadcasts), (2, 2));
            assert!(os.disk.is_none());
        }
    }

    #[test]
    fn failed_snapshot_and_invalid_data_never_change_windows_settings() {
        let mut os = Fake {
            fail_save: true,
            ..Default::default()
        };
        let mut manager = Manager::new();
        assert_eq!(manager.reconcile(&mut os, Some(FIRST)).unwrap_err(), BACKUP);
        assert!(manager.reconcile(&mut os, Some(80)).is_err());
        for data in [
            "broken",
            r#"[2,3,"","",49152,null]"#,
            r#"[1,16,"","",49152,null]"#,
            r#"[1,3,"","",0,null]"#,
            r#"[1,3,"","",49152,80]"#,
            r#"[1,3,"proxy\u0000example","",49152,null]"#,
            r#"[1,3,"","bad\nvalue",49152,null]"#,
        ] {
            os.disk = Some(data.as_bytes().to_vec());
            for port in [None, Some(FIRST)] {
                assert_eq!(manager.reconcile(&mut os, port).unwrap_err(), BACKUP);
                assert_eq!(os.disk.as_deref(), Some(data.as_bytes()));
            }
        }
        assert_eq!((os.writes, os.broadcasts), (0, 0));
    }
}
