//! WFP policy for Windows 10/11. One persistent sublayer, no changes to
//! existing firewall profiles/rules. Boot, persistent and dynamic filters
//! have separate lifetimes. Dynamic permits die with their BFE session.
use super::{baseline, tunnel_ip, Action, Layer, Result, Rule, LAYERS, UNCONFIRMED};
use std::{
    ffi::{c_void, OsStr},
    mem::zeroed,
    net::IpAddr,
    os::windows::ffi::OsStrExt,
    path::Path,
    ptr::{null, null_mut},
    time::{Duration, Instant},
};
use windows_sys::{
    core::{w, GUID},
    Win32::{
        Foundation::*,
        NetworkManagement::{IpHelper::*, WindowsFilteringPlatform::*},
        Networking::WinSock::{AF_INET, AF_INET6},
        Security::Authorization::{
            ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
        },
        System::Rpc::RPC_C_AUTHN_WINNT,
    },
};

const SUBLAYER: GUID = GUID::from_u128(0xa32ba01f_88d7_4ba9_8d42_7c9a01eb5b96);
fn check(code: u32) -> Result<()> {
    if code == 0 {
        Ok(())
    } else {
        Err(format!("Ошибка Windows Filtering Platform (0x{code:08X}). Проверьте службу BFE и права администратора."))
    }
}
fn wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain([0]).collect()
}
fn same(a: GUID, b: GUID) -> bool {
    (a.data1, a.data2, a.data3, a.data4) == (b.data1, b.data2, b.data3, b.data4)
}
fn layer(r: &Rule) -> GUID {
    match (r.layer, r.v6) {
        (Layer::Connect, false) => FWPM_LAYER_ALE_AUTH_CONNECT_V4,
        (Layer::Connect, true) => FWPM_LAYER_ALE_AUTH_CONNECT_V6,
        (Layer::Receive, false) => FWPM_LAYER_ALE_AUTH_RECV_ACCEPT_V4,
        (Layer::Receive, true) => FWPM_LAYER_ALE_AUTH_RECV_ACCEPT_V6,
        (Layer::Transport, false) => FWPM_LAYER_OUTBOUND_TRANSPORT_V4,
        (Layer::Transport, true) => FWPM_LAYER_OUTBOUND_TRANSPORT_V6,
    }
}
fn flags(r: &Rule) -> u32 {
    if r.boot {
        FWPM_FILTER_FLAG_BOOTTIME
    } else if r.key() != 0 {
        FWPM_FILTER_FLAG_PERSISTENT
    } else {
        0
    }
}

// BFE owns these allocations. Its free function takes the pointer by address.
struct Owned<T>(*mut T);
impl<T> Drop for Owned<T> {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { FwpmFreeMemory0((&mut self.0 as *mut *mut T).cast()) }
        }
    }
}

struct Identity {
    app: Owned<FWP_BYTE_BLOB>,
    sd: FWP_BYTE_BLOB,
}
impl Identity {
    fn system(binary: &Path) -> Result<Self> {
        unsafe {
            let mut app = Owned(null_mut());
            check(FwpmGetAppIdFromFileName0(
                wide(binary.as_os_str()).as_ptr(),
                &mut app.0,
            ))?;
            // ALE_USER_ID performs an access check for FWP_ACTRL_MATCH_FILTER (1).
            let mut descriptor: *mut c_void = null_mut();
            let mut len = 0;
            if ConvertStringSecurityDescriptorToSecurityDescriptorW(
                w!("D:(A;;0x1;;;SY)"),
                SDDL_REVISION_1,
                &mut descriptor,
                &mut len,
            ) == 0
            {
                return Err(UNCONFIRMED.into());
            }
            Ok(Self {
                app,
                sd: FWP_BYTE_BLOB {
                    size: len,
                    data: descriptor.cast(),
                },
            })
        }
    }
}
impl Drop for Identity {
    fn drop(&mut self) {
        unsafe {
            LocalFree(self.sd.data.cast());
        }
    }
}

// This is an RPC context handle, not a kernel HANDLE. The session is only
// edited by its creator and may be closed on the service stop thread.
struct Session(usize);
impl Drop for Session {
    fn drop(&mut self) {
        unsafe {
            FwpmEngineClose0(self.0 as HANDLE);
        }
    }
}
impl Session {
    fn open(dynamic: bool) -> Result<Self> {
        unsafe {
            let mut opts: FWPM_SESSION0 = zeroed();
            opts.txnWaitTimeoutInMSec = 5000;
            if dynamic {
                opts.flags = FWPM_SESSION_FLAG_DYNAMIC;
            }
            let mut handle = null_mut();
            check(FwpmEngineOpen0(
                null(),
                RPC_C_AUTHN_WINNT,
                null(),
                &opts,
                &mut handle,
            ))?;
            Ok(Self(handle as usize))
        }
    }
    fn edit(&self, f: impl FnOnce() -> Result<()>) -> Result<()> {
        unsafe {
            check(FwpmTransactionBegin0(self.0 as HANDLE, 0))?;
            let result = f().and_then(|_| check(FwpmTransactionCommit0(self.0 as HANDLE)));
            if result.is_err() {
                FwpmTransactionAbort0(self.0 as HANDLE);
            }
            result
        }
    }
    fn exists(&self) -> Result<bool> {
        unsafe {
            let mut sub = Owned(null_mut());
            let status = FwpmSubLayerGetByKey0(self.0 as HANDLE, &SUBLAYER, &mut sub.0);
            if status == FWP_E_SUBLAYER_NOT_FOUND as u32 {
                return Ok(false);
            }
            check(status)?;
            Ok(true)
        }
    }
    fn create(&self) -> Result<()> {
        unsafe {
            let mut name = wide(OsStr::new("SimpleVPN Kill Switch"));
            let mut sub: FWPM_SUBLAYER0 = zeroed();
            sub.subLayerKey = SUBLAYER;
            sub.displayData.name = name.as_mut_ptr();
            sub.flags = FWPM_SUBLAYER_FLAG_PERSISTENT;
            sub.weight = 0xfffe;
            check(FwpmSubLayerAdd0(self.0 as HANDLE, &sub, null_mut()))
        }
    }
    fn delete(&self, r: &Rule) -> Result<()> {
        let status = unsafe { FwpmFilterDeleteByKey0(self.0 as HANDLE, &GUID::from_u128(r.key())) };
        if status == FWP_E_FILTER_NOT_FOUND as u32 {
            Ok(())
        } else {
            check(status)
        }
    }
    fn verify_block(&self, r: &Rule) -> Result<()> {
        unsafe {
            let mut raw = Owned(null_mut());
            check(FwpmFilterGetByKey0(
                self.0 as HANDLE,
                &GUID::from_u128(r.key()),
                &mut raw.0,
            ))?;
            let filter = raw.0.as_ref().ok_or(UNCONFIRMED)?;
            if !same(filter.layerKey, layer(r))
                || !same(filter.subLayerKey, SUBLAYER)
                || filter.flags & flags(r) == 0
                || filter.flags & FWPM_FILTER_FLAG_DISABLED != 0
                || filter.numFilterConditions != 0
                || filter.action.r#type != FWP_ACTION_BLOCK
            {
                return Err(UNCONFIRMED.into());
            }
            Ok(())
        }
    }
    fn add(&self, r: &Rule, identity: Option<&Identity>) -> Result<()> {
        let mut clauses = Vec::<FWPM_FILTER_CONDITION0>::new();
        let mut add = |field, kind, value| {
            clauses.push(FWPM_FILTER_CONDITION0 {
                fieldKey: field,
                matchType: if same(field, FWPM_CONDITION_FLAGS) {
                    FWP_MATCH_FLAGS_ALL_SET
                } else {
                    FWP_MATCH_EQUAL
                },
                conditionValue: FWP_CONDITION_VALUE0 {
                    r#type: kind,
                    Anonymous: value,
                },
            })
        };
        // WFP copies the arrays and blobs during FwpmFilterAdd0. Keep all
        // backing storage live and at fixed addresses through that call.
        let mut ip6 = FWP_BYTE_ARRAY16 {
            byteArray16: [0; 16],
        };
        let mut luid;
        let mut ip = None;
        let mut ports = None;
        let mut proto = None;
        use FWP_CONDITION_VALUE0_0 as Val;
        match r.action {
            Action::Block => {}
            Action::Loopback => add(
                FWPM_CONDITION_FLAGS,
                FWP_UINT32,
                Val {
                    uint32: FWP_CONDITION_FLAG_IS_LOOPBACK,
                },
            ),
            Action::Dhcp => {
                ports = Some(if r.v6 { (546, 547) } else { (68, 67) });
                proto = Some(17);
                if r.layer != Layer::Receive {
                    ip = Some((
                        FWPM_CONDITION_IP_REMOTE_ADDRESS,
                        if r.v6 {
                            "ff02::1:2".parse().unwrap()
                        } else {
                            [255, 255, 255, 255].into()
                        },
                    ));
                }
            }
            Action::Neighbor(kind) => {
                // For ICMPv6 WFP represents type/code as local/remote port.
                ports = Some((kind, 0));
                proto = Some(58);
            }
            Action::Endpoint(_, protocol) | Action::Routed(protocol) => {
                if r.layer != Layer::Transport {
                    let owner = identity.ok_or(UNCONFIRMED)?;
                    add(
                        FWPM_CONDITION_ALE_APP_ID,
                        FWP_BYTE_BLOB_TYPE,
                        Val {
                            byteBlob: owner.app.0,
                        },
                    );
                    add(
                        FWPM_CONDITION_ALE_USER_ID,
                        FWP_SECURITY_DESCRIPTOR_TYPE,
                        Val {
                            sd: std::ptr::from_ref(&owner.sd).cast_mut(),
                        },
                    );
                }
                proto = Some(protocol);
                if let Action::Endpoint(dest, _) = r.action {
                    ip = Some((FWPM_CONDITION_IP_REMOTE_ADDRESS, dest.ip()));
                    add(
                        FWPM_CONDITION_IP_REMOTE_PORT,
                        FWP_UINT16,
                        Val {
                            uint16: dest.port(),
                        },
                    );
                }
            }
            Action::Tunnel(value) => {
                luid = value;
                add(
                    FWPM_CONDITION_IP_LOCAL_INTERFACE,
                    FWP_UINT64,
                    Val { uint64: &mut luid },
                );
                ip = Some((FWPM_CONDITION_IP_LOCAL_ADDRESS, tunnel_ip(r.v6)));
            }
        }
        if let Some(number) = proto {
            add(FWPM_CONDITION_IP_PROTOCOL, FWP_UINT8, Val { uint8: number });
        }
        if let Some((local, remote)) = ports {
            add(
                FWPM_CONDITION_IP_LOCAL_PORT,
                FWP_UINT16,
                Val { uint16: local },
            );
            add(
                FWPM_CONDITION_IP_REMOTE_PORT,
                FWP_UINT16,
                Val { uint16: remote },
            );
        }
        if let Some((field, address)) = ip {
            match address {
                IpAddr::V4(a) => add(
                    field,
                    FWP_UINT32,
                    Val {
                        uint32: u32::from(a),
                    },
                ),
                IpAddr::V6(a) => {
                    ip6.byteArray16 = a.octets();
                    add(
                        field,
                        FWP_BYTE_ARRAY16_TYPE,
                        Val {
                            byteArray16: &mut ip6,
                        },
                    );
                }
            }
        }
        unsafe {
            let deny = r.action == Action::Block;
            let mut name = wide(OsStr::new(if deny {
                "SimpleVPN Kill Switch · Block"
            } else {
                "SimpleVPN Kill Switch · Exception"
            }));
            let mut filter: FWPM_FILTER0 = zeroed();
            filter.displayData.name = name.as_mut_ptr();
            filter.filterKey = GUID::from_u128(r.key());
            filter.subLayerKey = SUBLAYER;
            filter.layerKey = layer(r);
            filter.flags = flags(r);
            // Soft permits cannot bypass a Windows Firewall block.
            filter.action.r#type = if deny {
                FWP_ACTION_BLOCK
            } else {
                FWP_ACTION_PERMIT
            };
            filter.weight.r#type = FWP_UINT8;
            filter.weight.Anonymous.uint8 = if deny { 1 } else { 14 };
            filter.numFilterConditions = clauses.len() as u32;
            if !clauses.is_empty() {
                filter.filterCondition = clauses.as_mut_ptr();
            }
            check(FwpmFilterAdd0(
                self.0 as HANDLE,
                &filter,
                null_mut(),
                null_mut(),
            ))
        }
    }
}

pub fn inspect() -> Result<bool> {
    Session::open(false)?.exists()
}

pub fn verify() -> Result<()> {
    let session = Session::open(false)?;
    for r in baseline().into_iter().filter(|r| r.action == Action::Block) {
        session.verify_block(&r)?;
    }
    Ok(())
}

pub fn activate() -> Result<()> {
    let session = Session::open(false)?;
    session.edit(|| {
        let existing = session.exists()?;
        if !existing {
            session.create()?;
        }
        for r in baseline() {
            if existing {
                session.delete(&r)?;
            }
            session.add(&r, None)?;
        }
        Ok(())
    })?;
    verify()
}

pub fn deactivate() -> Result<()> {
    let session = Session::open(false)?;
    session.edit(|| {
        if !session.exists()? {
            return Ok(());
        }
        for r in baseline() {
            session.delete(&r)?;
        }
        check(unsafe { FwpmSubLayerDeleteByKey0(session.0 as HANDLE, &SUBLAYER) })
    })
}

pub struct Lease(Session);
impl Lease {
    pub(super) fn permit(binary: &Path, rules: &[Rule]) -> Result<Self> {
        let session = Session::open(true)?;
        let identity = Identity::system(binary)?;
        session.edit(|| {
            for r in rules {
                session.add(r, Some(&identity))?;
            }
            Ok(())
        })?;
        Ok(Self(session))
    }
    pub(super) fn bootstrap() -> Result<Self> {
        let exe = std::env::current_exe().map_err(|_| UNCONFIRMED)?;
        let rules = [Layer::Connect, Layer::Transport].map(|layer| Rule {
            layer,
            v6: false,
            boot: false,
            action: Action::Endpoint("1.1.1.1:443".parse().unwrap(), 6),
        });
        Self::permit(&exe, &rules)
    }
    pub fn tunnel(&self, cancelled: &impl Fn() -> bool) -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !cancelled() && Instant::now() < deadline {
            if let Some(luid) = adapter() {
                self.0.edit(|| {
                    for layer in LAYERS {
                        for v6 in [false, true] {
                            self.0.add(
                                &Rule {
                                    layer,
                                    v6,
                                    boot: false,
                                    action: Action::Tunnel(luid),
                                },
                                None,
                            )?;
                        }
                    }
                    Ok(())
                })?;
                return verify();
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        Err("Не удалось проверить адаптер SimpleVPN. Прямой доступ заблокирован.".into())
    }
}

fn adapter() -> Option<u64> {
    unsafe {
        let mut row: MIB_IF_ROW2 = zeroed();
        if ConvertInterfaceAliasToLuid(w!("SimpleVPN"), &mut row.InterfaceLuid) != 0
            || GetIfEntry2(&mut row) != 0
            || row.InterfaceLuid.Value == 0
            || row.InterfaceAndOperStatusFlags._bitfield & 1 != 0
        {
            return None;
        }
        for v6 in [false, true] {
            let mut addr: MIB_UNICASTIPADDRESS_ROW = zeroed();
            addr.InterfaceLuid = row.InterfaceLuid;
            match tunnel_ip(v6) {
                IpAddr::V4(ip) => {
                    addr.Address.Ipv4.sin_family = AF_INET;
                    addr.Address.Ipv4.sin_addr.S_un.S_addr = u32::from_ne_bytes(ip.octets());
                }
                IpAddr::V6(ip) => {
                    addr.Address.Ipv6.sin6_family = AF_INET6;
                    addr.Address.Ipv6.sin6_addr.u.Byte = ip.octets();
                }
            }
            if GetUnicastIpAddressEntry(&mut addr) != 0 {
                return None;
            }
        }
        Some(row.InterfaceLuid.Value)
    }
}

/// A standby TUN sends the service's own traffic to WAIT too. Select the
/// source IPv4 address on the best remaining default route only for the
/// short-lived, fixed-destination DNS bootstrap client. No system route or
/// WFP rule is changed here. On Windows the default strong-host model
/// constrains outbound traffic to the interface owning the bound address.
pub(super) fn bootstrap_source() -> Option<IpAddr> {
    use windows_sys::Win32::Networking::WinSock::SOCKADDR_INET;
    let tunnel = adapter()?;
    // SAFETY: IP Helper supplies the complete variable-length table. Only
    // copy a chosen source address and release the table before returning.
    unsafe {
        let mut table = null_mut();
        if GetIpForwardTable2(AF_INET, &mut table) != NO_ERROR || table.is_null() {
            return None;
        }
        let rows = std::slice::from_raw_parts(
            std::ptr::addr_of!((*table).Table).cast::<MIB_IPFORWARD_ROW2>(),
            (*table).NumEntries as usize,
        );
        let mut target: SOCKADDR_INET = zeroed();
        target.Ipv4.sin_family = AF_INET;
        target.Ipv4.sin_addr.S_un.S_addr = u32::from_ne_bytes([1, 1, 1, 1]);
        let source = rows
            .iter()
            .filter_map(|row| {
                if row.DestinationPrefix.PrefixLength != 0
                    || row.Loopback != 0
                    || row.InterfaceLuid.Value == tunnel
                {
                    return None;
                }
                let mut nic: MIB_IPINTERFACE_ROW = zeroed();
                nic.Family = AF_INET;
                nic.InterfaceLuid = row.InterfaceLuid;
                if GetIpInterfaceEntry(&mut nic) != NO_ERROR
                    || nic.Connected == 0
                    || nic.DisableDefaultRoutes != 0
                {
                    return None;
                }
                let mut route = zeroed();
                let mut addr: SOCKADDR_INET = zeroed();
                if GetBestRoute2(
                    &row.InterfaceLuid,
                    0,
                    null(),
                    &target,
                    0,
                    &mut route,
                    &mut addr,
                ) != NO_ERROR
                    || addr.si_family != AF_INET
                    || route.InterfaceLuid.Value != row.InterfaceLuid.Value
                {
                    return None;
                }
                let ip = IpAddr::from(addr.Ipv4.sin_addr.S_un.S_addr.to_ne_bytes());
                if ip.is_unspecified() || ip.is_loopback() || ip == tunnel_ip(false) {
                    return None;
                }
                Some((row.Metric.saturating_add(nic.Metric), ip))
            })
            .min()
            .map(|(_, ip)| ip);
        FreeMibTable(table.cast());
        source
    }
}

/// Windows-only smoke test of actual WFP condition compatibility. BFE never
/// commits any of the test filters, even if a test assertion aborts.
#[cfg(test)]
#[test]
#[ignore = "requires a Windows administrator on an isolated test computer with Kill Switch off"]
fn windows_filter_plan_is_accepted_without_commit() {
    let session = Session::open(false).unwrap();
    let owner = Identity::system(&std::env::current_exe().unwrap()).unwrap();
    assert!(!session.exists().unwrap());
    unsafe {
        check(FwpmTransactionBegin0(session.0 as HANDLE, 0)).unwrap();
    }
    session.create().unwrap();
    for rule in baseline() {
        session.add(&rule, None).unwrap();
    }
    for rule in super::routed_egress() {
        session.add(&rule, Some(&owner)).unwrap();
    }
    for layer in LAYERS {
        for v6 in [false, true] {
            let ip = if v6 {
                "[2001:db8::1]:443"
            } else {
                "192.0.2.1:443"
            };
            let actions = [Action::Tunnel(1), Action::Endpoint(ip.parse().unwrap(), 6)];
            for action in actions {
                if layer == Layer::Receive && matches!(action, Action::Endpoint(..)) {
                    continue;
                }
                session
                    .add(
                        &Rule {
                            action,
                            v6,
                            layer,
                            boot: false,
                        },
                        Some(&owner),
                    )
                    .unwrap();
            }
        }
    }
    unsafe {
        check(FwpmTransactionAbort0(session.0 as HANDLE)).unwrap();
    }
    assert!(!session.exists().unwrap());
}
