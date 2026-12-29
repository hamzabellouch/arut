/*
 * Copyright (C) 2017 Tkno
 *
 * Licensed under the Apache License, Version 2.0 (the "License");
 * you may not use this file except in compliance with the License.
 * You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing, software
 * distributed under the License is distributed on an "AS IS" BASIS,
 * WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
 * See the License for the specific language governing permissions and
 * limitations under the License.
 */

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::Instant;

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StatusPhase {
    Idle = 0,
    Checking = 1,
    Installing = 2,
    Starting = 3,
    Reconnecting = 4,
}

impl StatusPhase {
    fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Checking,
            2 => Self::Installing,
            3 => Self::Starting,
            4 => Self::Reconnecting,
            _ => Self::Idle,
        }
    }
}

/// Lock-free transfer and connection counters shared between the relay loop and status display.
pub struct RelayStats {
    port: u16,
    rx_bytes: AtomicU64,
    tx_bytes: AtomicU64,
    rx_packets: AtomicU64,
    tx_packets: AtomicU64,
    tcp_open: AtomicUsize,
    udp_open: AtomicUsize,
    connected_clients: AtomicUsize,
    ever_connected: AtomicBool,
    phase: AtomicU8,
    device: Mutex<Option<String>>,
    connected_since: Mutex<Option<Instant>>,
}

#[derive(Clone, Debug)]
pub struct StatsSnapshot {
    pub port: u16,
    pub rx_bytes: u64,
    pub tx_bytes: u64,
    pub rx_packets: u64,
    pub tx_packets: u64,
    pub tcp_open: usize,
    pub udp_open: usize,
    pub connected_clients: usize,
    pub ever_connected: bool,
    pub phase: StatusPhase,
    pub device: Option<String>,
    pub uptime_secs: u64,
}

impl RelayStats {
    pub fn new(port: u16) -> Self {
        Self {
            port,
            rx_bytes: AtomicU64::new(0),
            tx_bytes: AtomicU64::new(0),
            rx_packets: AtomicU64::new(0),
            tx_packets: AtomicU64::new(0),
            tcp_open: AtomicUsize::new(0),
            udp_open: AtomicUsize::new(0),
            connected_clients: AtomicUsize::new(0),
            ever_connected: AtomicBool::new(false),
            phase: AtomicU8::new(StatusPhase::Idle as u8),
            device: Mutex::new(None),
            connected_since: Mutex::new(None),
        }
    }

    #[inline]
    pub fn add_download_bytes(&self, bytes: u64) {
        self.rx_bytes.fetch_add(bytes, Ordering::Relaxed);
    }

    #[inline]
    pub fn add_download_packet(&self) {
        self.rx_packets.fetch_add(1, Ordering::Relaxed);
    }

    #[inline]
    pub fn add_upload_packet(&self, bytes: u64) {
        self.tx_bytes.fetch_add(bytes, Ordering::Relaxed);
        self.tx_packets.fetch_add(1, Ordering::Relaxed);
    }

    #[inline]
    pub fn inc_tcp(&self) {
        self.tcp_open.fetch_add(1, Ordering::Relaxed);
    }

    #[inline]
    pub fn dec_tcp(&self) {
        let _ = self
            .tcp_open
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |v| v.checked_sub(1));
    }

    #[inline]
    pub fn inc_udp(&self) {
        self.udp_open.fetch_add(1, Ordering::Relaxed);
    }

    #[inline]
    pub fn dec_udp(&self) {
        let _ = self
            .udp_open
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |v| v.checked_sub(1));
    }

    pub fn set_phase(&self, phase: StatusPhase) {
        self.phase.store(phase as u8, Ordering::Relaxed);
    }

    pub fn connected_clients(&self) -> usize {
        self.connected_clients.load(Ordering::Relaxed)
    }

    pub fn client_connected(&self) {
        let prev = self.connected_clients.fetch_add(1, Ordering::Relaxed);
        self.ever_connected.store(true, Ordering::Relaxed);
        self.phase.store(StatusPhase::Idle as u8, Ordering::Relaxed);
        if prev == 0 {
            if let Ok(mut since) = self.connected_since.lock() {
                *since = Some(Instant::now());
            }
        }
    }

    pub fn client_disconnected(&self) {
        let prev = self
            .connected_clients
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |v| v.checked_sub(1))
            .unwrap_or(0);
        if prev <= 1 {
            if let Ok(mut since) = self.connected_since.lock() {
                *since = None;
            }
        }
    }

    pub fn set_device(&self, serial: Option<String>) {
        if let Ok(mut dev) = self.device.lock() {
            *dev = serial;
        }
    }

    pub fn snapshot(&self) -> StatsSnapshot {
        let device = self.device.lock().ok().and_then(|d| d.clone());
        let uptime_secs = self
            .connected_since
            .lock()
            .ok()
            .and_then(|s| s.map(|t| t.elapsed().as_secs()))
            .unwrap_or(0);
        StatsSnapshot {
            port: self.port,
            rx_bytes: self.rx_bytes.load(Ordering::Relaxed),
            tx_bytes: self.tx_bytes.load(Ordering::Relaxed),
            rx_packets: self.rx_packets.load(Ordering::Relaxed),
            tx_packets: self.tx_packets.load(Ordering::Relaxed),
            tcp_open: self.tcp_open.load(Ordering::Relaxed),
            udp_open: self.udp_open.load(Ordering::Relaxed),
            connected_clients: self.connected_clients.load(Ordering::Relaxed),
            ever_connected: self.ever_connected.load(Ordering::Relaxed),
            phase: StatusPhase::from_u8(self.phase.load(Ordering::Relaxed)),
            device,
            uptime_secs,
        }
    }

    /// Format a compact 6-line plain-text terminal summary keeping every line under 80 columns.
    pub fn format_lines(
        version: &str,
        current: &StatsSnapshot,
        dl_bps: f64,
        ul_bps: f64,
    ) -> [String; 6] {
        let device = current.device.as_deref().unwrap_or("Waiting...");
        let line1 = format!("ARUT v{}", version);
        let line2 = format!("Device: {}", device);

        let status = if current.phase == StatusPhase::Installing {
            "Installing client".to_string()
        } else if current.connected_clients == 1 {
            "Connected".to_string()
        } else if current.connected_clients > 1 {
            format!("Connected ({})", current.connected_clients)
        } else {
            match current.phase {
                StatusPhase::Checking => "Checking ARUT client".to_string(),
                StatusPhase::Installing => "Installing client".to_string(),
                StatusPhase::Starting => "Starting client".to_string(),
                StatusPhase::Reconnecting => "Reconnecting".to_string(),
                StatusPhase::Idle => {
                    if current.ever_connected {
                        "Disconnected (USB unplugged)".to_string()
                    } else {
                        "Waiting for device".to_string()
                    }
                }
            }
        };
        let line3 = format!("Status: {}", status);
        let line4 = format!(
            "Uptime: {} | Port: {} | TCP: {}, UDP: {}",
            format_duration(current.uptime_secs),
            current.port,
            current.tcp_open,
            current.udp_open
        );
        let line5 = format!(
            "Download: {} ({} packets) - {}",
            format_bytes(current.rx_bytes),
            format_count(current.rx_packets),
            format_mbps(dl_bps)
        );
        let line6 = format!(
            "Upload: {} ({} packets) - {}",
            format_bytes(current.tx_bytes),
            format_count(current.tx_packets),
            format_mbps(ul_bps)
        );

        [line1, line2, line3, line4, line5, line6]
    }
}

pub fn format_duration(secs: u64) -> String {
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    format!("{:02}:{:02}:{:02}", h, m, s)
}

pub fn format_mbps(bytes_per_sec: f64) -> String {
    let mbps = (bytes_per_sec * 8.0) / 1_000_000.0;
    format!("{:.1} Mbps", mbps)
}

pub fn format_bytes(bytes: u64) -> String {
    if bytes < 1_000 {
        format!("{} B", bytes)
    } else if bytes < 1_000_000 {
        format!("{:.1} KB", bytes as f64 / 1_000.0)
    } else if bytes < 1_000_000_000 {
        format!("{:.1} MB", bytes as f64 / 1_000_000.0)
    } else if bytes < 1_000_000_000_000 {
        format!("{:.2} GB", bytes as f64 / 1_000_000_000.0)
    } else {
        format!("{:.2} TB", bytes as f64 / 1_000_000_000_000.0)
    }
}

pub fn format_count(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_lines_with_full_words_and_details_above() {
        let curr = StatsSnapshot {
            port: 26074,
            rx_bytes: 4_420_000,
            tx_bytes: 980_000,
            rx_packets: 68_634,
            tx_packets: 66_071,
            tcp_open: 6,
            udp_open: 4,
            connected_clients: 1,
            ever_connected: true,
            phase: StatusPhase::Idle,
            device: Some("R9HN604R2VJ".into()),
            uptime_secs: 66,
        };
        let lines = RelayStats::format_lines("0.1.0-beta", &curr, 3_420_000.0, 480_000.0);
        assert_eq!(lines[0], "ARUT v0.1.0-beta");
        assert_eq!(lines[1], "Device: R9HN604R2VJ");
        assert_eq!(lines[2], "Status: Connected");
        assert_eq!(lines[3], "Uptime: 00:01:06 | Port: 26074 | TCP: 6, UDP: 4");
        assert_eq!(lines[4], "Download: 4.4 MB (68,634 packets) - 27.4 Mbps");
        assert_eq!(lines[5], "Upload: 980.0 KB (66,071 packets) - 3.8 Mbps");
        for line in &lines {
            assert!(line.len() < 80, "line too long for 80-col terminal: {}", line);
        }
    }

    #[test]
    fn counters_do_not_underflow() {
        let stats = RelayStats::new(26074);
        stats.dec_tcp();
        stats.dec_udp();
        stats.client_disconnected();
        let snap = stats.snapshot();
        assert_eq!(snap.tcp_open, 0);
        assert_eq!(snap.udp_open, 0);
        assert_eq!(snap.connected_clients, 0);
    }

    #[test]
    fn disconnected_and_phase_lines_stay_under_80_cols() {
        let snap = StatsSnapshot {
            port: 26074,
            rx_bytes: 420_800_000,
            tx_bytes: 20_100_000,
            rx_packets: 68_634,
            tx_packets: 66_071,
            tcp_open: 0,
            udp_open: 0,
            connected_clients: 0,
            ever_connected: true,
            phase: StatusPhase::Idle,
            device: Some("R9HN604R2VJ".into()),
            uptime_secs: 0,
        };
        let lines = RelayStats::format_lines("0.1.0-beta", &snap, 0.0, 0.0);
        assert!(lines[2].contains("Disconnected"));
        for line in &lines {
            assert!(line.len() < 80, "line too long: {}", line);
        }

        for phase in [
            StatusPhase::Checking,
            StatusPhase::Installing,
            StatusPhase::Starting,
            StatusPhase::Reconnecting,
        ] {
            let mut p = snap.clone();
            p.phase = phase;
            let pl = RelayStats::format_lines("0.1.0-beta", &p, 0.0, 0.0);
            for line in &pl {
                assert!(line.len() < 80, "phase {:?} line too long: {}", phase, line);
            }
        }

        // Already-connected clients must show Connected even if a transient Starting/Checking phase is set.
        let mut connected_starting = snap.clone();
        connected_starting.connected_clients = 1;
        connected_starting.phase = StatusPhase::Starting;
        let cl = RelayStats::format_lines("0.1.0-beta", &connected_starting, 0.0, 0.0);
        assert_eq!(cl[2], "Status: Connected");
    }
}
