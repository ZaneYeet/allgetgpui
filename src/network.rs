//! Windows metered-network detection for auto-update gating.
//!
//! Only runs immediately before a scheduled background auto-update (0% idle CPU).

use std::process::{Command, Stdio};
use std::time::Instant;

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Current internet connection cost classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetworkCost {
    Unmetered,
    Metered,
    Offline,
    Unknown,
}

impl NetworkCost {
    #[must_use]
    pub const fn is_metered(self) -> bool {
        matches!(self, Self::Metered)
    }

    #[must_use]
    pub const fn is_offline(self) -> bool {
        matches!(self, Self::Offline)
    }
}

/// Detect whether the active Windows internet connection is metered.
#[cfg(target_os = "windows")]
#[must_use]
pub fn detect_network_cost() -> NetworkCost {
    use std::os::windows::process::CommandExt;

    // Official WinRT NetworkInformation API queried without extra Rust dependencies.
    const SCRIPT: &str = "\
$ErrorActionPreference='SilentlyContinue';\
Add-Type -AssemblyName System.Runtime.WindowsRuntime | Out-Null;\
[Windows.Networking.Connectivity.NetworkInformation,Windows.Networking.Connectivity,ContentType=WindowsRuntime] | Out-Null;\
$p=[Windows.Networking.Connectivity.NetworkInformation]::GetInternetConnectionProfile();\
if($null -eq $p){'OFFLINE';exit};\
$c=$p.GetConnectionCost();\
if($null -eq $c){'UNKNOWN';exit};\
if($c.Roaming -or $c.OverDataLimit -or $c.ApproachingDataLimit -or ($c.NetworkCostType -ne 'Unrestricted')){'METERED'}else{'UNMETERED'}";

    let mut cmd = Command::new("powershell.exe");
    cmd.args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command", SCRIPT])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW);

    let Ok(output) = cmd.output() else {
        return NetworkCost::Unknown;
    };
    let text = String::from_utf8_lossy(&output.stdout);
    match text.trim().to_ascii_uppercase().as_str() {
        "UNMETERED" => NetworkCost::Unmetered,
        "METERED" => NetworkCost::Metered,
        "OFFLINE" => NetworkCost::Offline,
        _ => NetworkCost::Unknown,
    }
}

#[cfg(not(target_os = "windows"))]
#[must_use]
pub fn detect_network_cost() -> NetworkCost {
    NetworkCost::Unmetered
}

/// Lightweight, allocation-minimal live download speed sampler using Win32 `GetIfTable`.
///
/// Measures real incoming bytes/sec across active non-loopback network interfaces without
/// spawning any subprocesses or adding external crates.
pub struct NetworkSpeedMonitor {
    #[cfg(target_os = "windows")]
    buf: Vec<u8>,
    last_rx: Option<u32>,
    last_at: Option<Instant>,
}

impl Default for NetworkSpeedMonitor {
    fn default() -> Self {
        Self::new()
    }
}

impl NetworkSpeedMonitor {
    #[must_use]
    pub fn new() -> Self {
        Self {
            #[cfg(target_os = "windows")]
            buf: vec![0u8; 16 * 1024],
            last_rx: None,
            last_at: None,
        }
    }

    /// Sample current download rate in bytes/sec.
    pub fn sample_download_bps(&mut self) -> f64 {
        let now = Instant::now();
        let Some(cur_rx) = self.read_total_rx_octets() else {
            return 0.0;
        };
        let Some((prev_rx, prev_at)) = self.last_rx.zip(self.last_at) else {
            self.last_rx = Some(cur_rx);
            self.last_at = Some(now);
            return 0.0;
        };
        let dt = now.duration_since(prev_at).as_secs_f64();
        self.last_rx = Some(cur_rx);
        self.last_at = Some(now);

        if dt < 0.1 || (cur_rx == 0 && prev_rx > 0) {
            return 0.0;
        }
        cur_rx.wrapping_sub(prev_rx) as f64 / dt
    }

    #[cfg(target_os = "windows")]
    fn read_total_rx_octets(&mut self) -> Option<u32> {
        const NO_ERROR: u32 = 0;
        const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
        const IF_TYPE_LOOPBACK: u32 = 24;
        const IF_TYPE_TUNNEL: u32 = 131;
        const IF_OPER_STATUS_CONNECTED: u32 = 4;
        const IF_OPER_STATUS_OPERATIONAL: u32 = 5;

        #[repr(C)]
        struct MibIfRow {
            wsz_name: [u16; 256],
            dw_index: u32,
            dw_type: u32,
            dw_mtu: u32,
            dw_speed: u32,
            dw_phys_addr_len: u32,
            b_phys_addr: [u8; 8],
            dw_admin_status: u32,
            dw_oper_status: u32,
            dw_last_change: u32,
            dw_in_octets: u32,
            dw_in_ucast_pkts: u32,
            dw_in_nucast_pkts: u32,
            dw_in_discards: u32,
            dw_in_errors: u32,
            dw_in_unknown_protos: u32,
            dw_out_octets: u32,
            dw_out_ucast_pkts: u32,
            dw_out_nucast_pkts: u32,
            dw_out_discards: u32,
            dw_out_errors: u32,
            dw_out_qlen: u32,
            dw_descr_len: u32,
            b_descr: [u8; 256],
        }

        const _: () = assert!(std::mem::size_of::<MibIfRow>() == 860);

        #[link(name = "iphlpapi")]
        unsafe extern "system" {
            fn GetIfTable(p_if_table: *mut u8, pdw_size: *mut u32, b_order: i32) -> u32;
        }

        let mut size = self.buf.len() as u32;
        // SAFETY: `self.buf` is writable for `size` bytes; if too small Windows writes the
        // required byte count to `size` and returns `ERROR_INSUFFICIENT_BUFFER`.
        let mut rc = unsafe { GetIfTable(self.buf.as_mut_ptr(), &mut size, 0) };
        if rc == ERROR_INSUFFICIENT_BUFFER {
            let needed = (size as usize).clamp(4096, 1024 * 1024);
            self.buf.resize(needed, 0);
            size = self.buf.len() as u32;
            // SAFETY: `self.buf` was just resized to `needed` writable bytes.
            rc = unsafe { GetIfTable(self.buf.as_mut_ptr(), &mut size, 0) };
        }
        if rc != NO_ERROR || self.buf.len() < 4 {
            return None;
        }

        let count = u32::from_ne_bytes([self.buf[0], self.buf[1], self.buf[2], self.buf[3]]) as usize;
        let row_size = std::mem::size_of::<MibIfRow>();
        let rows_offset = std::mem::align_of::<MibIfRow>();
        let max_rows = self.buf.len().saturating_sub(rows_offset) / row_size;
        let n = count.min(max_rows);

        let mut total = 0u32;
        for i in 0..n {
            let offset = rows_offset + i * row_size;
            // SAFETY: bounds checked above against `self.buf.len()`; `read_unaligned` avoids
            // any alignment assumptions on the heap buffer.
            let row = unsafe { std::ptr::read_unaligned(self.buf.as_ptr().add(offset).cast::<MibIfRow>()) };
            if row.dw_type == IF_TYPE_LOOPBACK || row.dw_type == IF_TYPE_TUNNEL {
                continue;
            }
            if row.dw_oper_status != IF_OPER_STATUS_CONNECTED
                && row.dw_oper_status != IF_OPER_STATUS_OPERATIONAL
            {
                continue;
            }
            total = total.wrapping_add(row.dw_in_octets);
        }
        Some(total)
    }

    #[cfg(not(target_os = "windows"))]
    fn read_total_rx_octets(&mut self) -> Option<u32> {
        Some(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn network_cost_helpers_match_variants() {
        assert!(NetworkCost::Metered.is_metered());
        assert!(!NetworkCost::Unmetered.is_metered());
        assert!(NetworkCost::Offline.is_offline());
    }
}
