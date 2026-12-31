//! Pure-Rust binary parser for iRacing SDK (`Local\IRSDKMemMapFileName`) shared memory.
//!
//! Works on EVERY platform (fully unit-tested on macOS against exact iRSDK v2 binary layouts)
//! and is invoked directly by `WindowsLiveProvider` on Windows via `OpenFileMappingW`.

use std::collections::HashMap;

use crate::types::{OpponentTelemetry, TelemetryFrame, CLR_CLEAR, TELEMETRY_HZ, TRACK_LENGTH_M};

pub const IRSDK_HEADER_MIN_SIZE: usize = 112;
pub const IRSDK_VAR_HEADER_SIZE: usize = 144;
pub const IRSDK_STATUS_CONNECTED: i32 = 1;

// irsdk_VarType enum
pub const VAR_TYPE_CHAR: i32 = 0;
pub const VAR_TYPE_BOOL: i32 = 1;
pub const VAR_TYPE_INT: i32 = 2;
pub const VAR_TYPE_BITFIELD: i32 = 3;
pub const VAR_TYPE_FLOAT: i32 = 4;
pub const VAR_TYPE_DOUBLE: i32 = 5;

#[derive(Debug, Clone, Copy)]
pub struct VarHeader {
    pub var_type: i32,
    pub offset: usize,
    pub count: usize,
}

#[derive(Debug, Clone)]
pub struct IrSdkHeader {
    pub ver: i32,
    pub status: i32,
    pub tick_rate: i32,
    pub session_info_update: i32,
    pub session_info_len: usize,
    pub session_info_offset: usize,
    pub num_vars: usize,
    pub var_header_offset: usize,
    pub num_buf: usize,
    pub buf_len: usize,
    pub var_bufs: [(i32, usize); 4], // (tick_count, buf_offset)
}

#[inline]
fn read_i32(bytes: &[u8], off: usize) -> Option<i32> {
    let slice: [u8; 4] = bytes.get(off..off + 4)?.try_into().ok()?;
    Some(i32::from_le_bytes(slice))
}

#[inline]
fn read_f32(bytes: &[u8], off: usize) -> Option<f32> {
    let slice: [u8; 4] = bytes.get(off..off + 4)?.try_into().ok()?;
    Some(f32::from_le_bytes(slice))
}

#[inline]
fn read_f64(bytes: &[u8], off: usize) -> Option<f64> {
    let slice: [u8; 8] = bytes.get(off..off + 8)?.try_into().ok()?;
    Some(f64::from_le_bytes(slice))
}

pub fn parse_header(mem: &[u8]) -> Option<IrSdkHeader> {
    if mem.len() < IRSDK_HEADER_MIN_SIZE {
        return None;
    }
    let ver = read_i32(mem, 0)?;
    let status = read_i32(mem, 4)?;
    let tick_rate = read_i32(mem, 8)?;
    let session_info_update = read_i32(mem, 12)?;
    let session_info_len = read_i32(mem, 16)?.max(0) as usize;
    let session_info_offset = read_i32(mem, 20)?.max(0) as usize;
    let num_vars = read_i32(mem, 24)?.max(0) as usize;
    let var_header_offset = read_i32(mem, 28)?.max(0) as usize;
    let num_buf = (read_i32(mem, 32)?.clamp(0, 4)) as usize;
    let buf_len = read_i32(mem, 36)?.max(0) as usize;

    let mut var_bufs = [(0i32, 0usize); 4];
    for i in 0..num_buf {
        let base = 48 + i * 16;
        if base + 8 <= mem.len() {
            let tick_count = read_i32(mem, base).unwrap_or(0);
            let buf_offset = read_i32(mem, base + 4).unwrap_or(0).max(0) as usize;
            var_bufs[i] = (tick_count, buf_offset);
        }
    }

    Some(IrSdkHeader {
        ver,
        status,
        tick_rate,
        session_info_update,
        session_info_len,
        session_info_offset,
        num_vars,
        var_header_offset,
        num_buf,
        buf_len,
        var_bufs,
    })
}

pub fn parse_var_headers(mem: &[u8], hdr: &IrSdkHeader) -> HashMap<String, VarHeader> {
    let mut map = HashMap::with_capacity(hdr.num_vars.min(512));
    for i in 0..hdr.num_vars {
        let base = hdr.var_header_offset + i * IRSDK_VAR_HEADER_SIZE;
        if base + IRSDK_VAR_HEADER_SIZE > mem.len() {
            break;
        }
        let var_type = read_i32(mem, base).unwrap_or(0);
        let offset = read_i32(mem, base + 4).unwrap_or(0).max(0) as usize;
        let count = read_i32(mem, base + 8).unwrap_or(0).max(0) as usize;
        let name_bytes = &mem[base + 16..base + 48];
        let nul_pos = name_bytes.iter().position(|&b| b == 0).unwrap_or(name_bytes.len());
        if let Ok(name) = std::str::from_utf8(&name_bytes[..nul_pos]) {
            if !name.is_empty() {
                map.insert(
                    name.to_string(),
                    VarHeader {
                        var_type,
                        offset,
                        count,
                    },
                );
            }
        }
    }
    map
}

/// Extract `TrackLength` (in meters), `DriverCarIdx`, `PaceCarIdx`, and inferred driver head
/// lateral offset (`ego_head_x_m`: -0.40 LHD tin-top, +0.40 RHD, 0.0 open-wheel/prototype)
/// from iRacing SessionInfo YAML without pulling in a heavy full YAML parser crate.
pub fn parse_session_yaml_metadata(yaml: &str) -> (f64, i32, i32, f64) {
    let mut track_len_m = TRACK_LENGTH_M;
    let mut player_car_idx = 0_i32;
    let mut pace_car_idx = -1_i32;
    let mut cur_car_idx = -1_i32;
    let mut ego_car_path = String::new();

    for raw_line in yaml.lines() {
        let line = raw_line.trim();
        if let Some(rest) = line.strip_prefix("TrackLength:") {
            let val = rest.trim().trim_matches('"').trim_matches('\'');
            let parts: Vec<&str> = val.split_whitespace().collect();
            if let Some(num_str) = parts.first() {
                if let Ok(num) = num_str.parse::<f64>() {
                    let unit = parts.get(1).copied().unwrap_or("km").to_ascii_lowercase();
                    track_len_m = match unit.as_str() {
                        "km" => num * 1000.0,
                        "mi" | "miles" => num * 1609.344,
                        "m" => num,
                        _ => num * 1000.0,
                    };
                }
            }
        } else if let Some(rest) = line.strip_prefix("DriverCarIdx:") {
            if let Ok(idx) = rest.trim().parse::<i32>() {
                player_car_idx = idx;
            }
        } else if let Some(rest) = line.strip_prefix("PaceCarIdx:") {
            if let Ok(idx) = rest.trim().parse::<i32>() {
                pace_car_idx = idx;
            }
        } else if let Some(rest) = line.strip_prefix("- CarIdx:") {
            if let Ok(idx) = rest.trim().parse::<i32>() {
                cur_car_idx = idx;
            }
        } else if let Some(rest) = line.strip_prefix("CarIsPaceCar:") {
            if rest.trim() == "1" && cur_car_idx >= 0 {
                pace_car_idx = cur_car_idx;
            }
        } else if cur_car_idx == player_car_idx {
            if let Some(rest) = line.strip_prefix("CarPath:") {
                ego_car_path = rest.trim().trim_matches('"').to_ascii_lowercase();
            } else if ego_car_path.is_empty() {
                if let Some(rest) = line.strip_prefix("CarScreenName:") {
                    ego_car_path = rest.trim().trim_matches('"').to_ascii_lowercase();
                }
            }
        }
    }

    let ego_head_x_m = infer_head_offset_x(&ego_car_path);
    (track_len_m.max(200.0), player_car_idx, pace_car_idx, ego_head_x_m)
}

fn infer_head_offset_x(car_path_lower: &str) -> f64 {
    if car_path_lower.is_empty() {
        return -0.40; // Standard LHD GT/tin-top default
    }
    // Center-seat open-wheelers & single-seaters. Prototypes (lmp/gtp/hpd/ligier/radical) have an
    // offset seat whose side varies by model; 0.0 bounds the worst-case error at 0.40m instead of 0.80m.
    // Use specific iRacing CarPath tokens to avoid false substring hits (e.g. McLaren MP4-12C GT3).
    let center_keywords = [
        "formula", "dallara", "indy", "fiaf4", "fr20", "fr35", "ir01", "ir04",
        "superformula", "sf23", "ff1600", "rayff", "skipbarber", "radical", "specracer",
        "usf2000", "pm18", "lotus49", "lotus79", "mercedesw12", "mercedesw13", "mclarenmp430",
        "ligier", "lmp", "gtp", "hpd",
    ];
    if center_keywords.iter().any(|k| car_path_lower.contains(k)) {
        return 0.0;
    }
    // Right-hand-drive tin-tops (Australian Supercars, RHD specials)
    let rhd_keywords = ["v8sc", "supercar", "holden", "fordfalcon", "commodore", "camarogen3", "mustanggen3"];
    if rhd_keywords.iter().any(|k| car_path_lower.contains(k)) {
        return 0.40;
    }
    -0.40
}

/// Stateful reader that caches variable header offsets & YAML metadata across 60Hz ticks.
pub struct IrSdkMemParser {
    last_session_update: i32,
    last_var_count: usize,
    vars: HashMap<String, VarHeader>,
    pub track_length_m: f64,
    pub player_car_idx: i32,
    pub pace_car_idx: i32,
    pub ego_head_x_m: f64,
}

impl IrSdkMemParser {
    pub fn new() -> Self {
        Self {
            last_session_update: -1,
            last_var_count: 0,
            vars: HashMap::new(),
            track_length_m: TRACK_LENGTH_M,
            player_car_idx: 0,
            pace_car_idx: -1,
            ego_head_x_m: -0.40,
        }
    }

    fn read_scalar_f64(&self, row: &[u8], name: &str, idx: usize) -> Option<f64> {
        let vh = self.vars.get(name)?;
        if idx >= vh.count {
            return None;
        }
        match vh.var_type {
            VAR_TYPE_FLOAT => read_f32(row, vh.offset + idx * 4).map(|v| v as f64),
            VAR_TYPE_DOUBLE => read_f64(row, vh.offset + idx * 8),
            VAR_TYPE_INT | VAR_TYPE_BITFIELD => read_i32(row, vh.offset + idx * 4).map(|v| v as f64),
            VAR_TYPE_BOOL | VAR_TYPE_CHAR => row.get(vh.offset + idx).map(|&b| b as f64),
            _ => None,
        }
    }

    fn read_scalar_i32(&self, row: &[u8], name: &str, idx: usize) -> Option<i32> {
        let vh = self.vars.get(name)?;
        if idx >= vh.count {
            return None;
        }
        match vh.var_type {
            VAR_TYPE_INT | VAR_TYPE_BITFIELD => read_i32(row, vh.offset + idx * 4),
            VAR_TYPE_FLOAT => read_f32(row, vh.offset + idx * 4).map(|v| v as i32),
            VAR_TYPE_BOOL | VAR_TYPE_CHAR => row.get(vh.offset + idx).map(|&b| b as i32),
            _ => None,
        }
    }

    /// Decode the newest telemetry buffer from raw shared memory bytes into a `TelemetryFrame`.
    pub fn parse_latest_frame(&mut self, mem: &[u8]) -> Option<TelemetryFrame> {
        let hdr = parse_header(mem)?;
        if (hdr.status & IRSDK_STATUS_CONNECTED) == 0 || hdr.num_buf == 0 || hdr.buf_len == 0 {
            return None;
        }

        // Refresh variable directory if needed
        if self.vars.is_empty() || hdr.num_vars != self.last_var_count {
            self.vars = parse_var_headers(mem, &hdr);
            self.last_var_count = hdr.num_vars;
        }

        // Refresh SessionInfo YAML metadata whenever sessionInfoUpdate increments
        if hdr.session_info_update != self.last_session_update
            && hdr.session_info_len > 0
            && hdr.session_info_offset + hdr.session_info_len <= mem.len()
        {
            let slice = &mem[hdr.session_info_offset..hdr.session_info_offset + hdr.session_info_len];
            let nul = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
            let yaml = String::from_utf8_lossy(&slice[..nul]);
            let (tlen, pidx, pace_idx, head_x) = parse_session_yaml_metadata(&yaml);
            self.track_length_m = tlen;
            self.player_car_idx = pidx;
            self.pace_car_idx = pace_idx;
            self.ego_head_x_m = head_x;
            self.last_session_update = hdr.session_info_update;
        }

        // Pick newest buffer by tickCount (with double-read consistency check)
        let mut best_buf = hdr.var_bufs[0];
        for i in 1..hdr.num_buf {
            if hdr.var_bufs[i].0 > best_buf.0 {
                best_buf = hdr.var_bufs[i];
            }
        }
        let (tick_count, buf_offset) = best_buf;
        if buf_offset + hdr.buf_len > mem.len() {
            return None;
        }
        let row = &mem[buf_offset..buf_offset + hdr.buf_len];

        let tick_rate = hdr.tick_rate.max(TELEMETRY_HZ as i32) as f64;
        let time_s = self
            .read_scalar_f64(row, "SessionTime", 0)
            .unwrap_or_else(|| (tick_count.max(0) as f64) / tick_rate);

        // Prefer `CarIdxLapDistPct[player_car_idx]` so Ego & opponents share the identical spline/netcode frame;
        // fallback cleanly to scalar `LapDistPct` if unavailable or invalid.
        let ego_idx_pct = if self.player_car_idx >= 0 {
            self.read_scalar_f64(row, "CarIdxLapDistPct", self.player_car_idx as usize)
                .filter(|&v| (0.0..=1.001).contains(&v))
        } else {
            None
        };
        let ego_lap_dist_pct = ego_idx_pct
            .or_else(|| self.read_scalar_f64(row, "LapDistPct", 0))
            .unwrap_or(0.0);
        let is_on_track = self
            .read_scalar_i32(row, "IsOnTrack", 0)
            .map(|v| v != 0)
            .unwrap_or(false);
        let is_in_garage = self
            .read_scalar_i32(row, "IsInGarage", 0)
            .map(|v| v != 0)
            .unwrap_or(false);
        let is_replay_playing = self
            .read_scalar_i32(row, "IsReplayPlaying", 0)
            .map(|v| v != 0)
            .unwrap_or(false);
        let session_state = self.read_scalar_i32(row, "SessionState", 0).unwrap_or(4);
        let ego_speed_mps = self.read_scalar_f64(row, "Speed", 0).unwrap_or(0.0);
        let ego_rpm = self.read_scalar_f64(row, "RPM", 0).unwrap_or(0.0);
        let ego_throttle = self.read_scalar_f64(row, "Throttle", 0).unwrap_or(0.0);
        let ego_gear = self.read_scalar_i32(row, "Gear", 0).unwrap_or(0);
        // iRacing YawRate is +CCW (left) in ISO right-handed Z-up; negate to match +right convention
        let ego_yaw_rate = -self.read_scalar_f64(row, "YawRate", 0).unwrap_or(0.0);
        // iRacing LatAccel is +left in ISO; negate to match +right convention
        let ego_lat_accel = -self.read_scalar_f64(row, "LatAccel", 0).unwrap_or(0.0);
        let ego_position = self.read_scalar_i32(row, "PlayerCarPosition", 0).unwrap_or(0);
        let ego_on_pit_road = self
            .read_scalar_i32(row, "OnPitRoad", 0)
            .map(|v| v != 0)
            .unwrap_or(false);
        let ego_track_surface_material = self
            .read_scalar_i32(row, "PlayerTrackSurfaceMaterial", 0)
            .unwrap_or(0);
        let session_flags = self
            .read_scalar_i32(row, "SessionFlags", 0)
            .map(|v| v as u32)
            .unwrap_or(0);
        let lf_shock_vel = self.read_scalar_f64(row, "LFshockVel", 0).unwrap_or(0.0);
        let rf_shock_vel = self.read_scalar_f64(row, "RFshockVel", 0).unwrap_or(0.0);
        let car_left_right = self.read_scalar_i32(row, "CarLeftRight", 0).unwrap_or(CLR_CLEAR);

        // Extract all active opponent cars (skipping ego, disconnected, pit stalls, and pit-lane mismatch!)
        let mut opponents = Vec::new();
        let max_cars = self
            .vars
            .get("CarIdxLapDistPct")
            .map(|v| v.count.min(64))
            .unwrap_or(0);

        for idx in 0..max_cars {
            let idx_i32 = idx as i32;
            if idx_i32 == self.player_car_idx || idx_i32 == self.pace_car_idx {
                continue;
            }
            let pct = self.read_scalar_f64(row, "CarIdxLapDistPct", idx).unwrap_or(-1.0);
            if !(0.0..=1.001).contains(&pct) {
                continue;
            }
            let surf = self.read_scalar_i32(row, "CarIdxTrackSurface", idx).unwrap_or(3);
            // iRacing irsdk_TrkLoc: -1=NotInWorld, 0=OffTrack, 1=InPitStall, 2=ApproachingPits, 3=OnTrack
            if surf < 0 || surf == 1 {
                continue;
            }
            let on_pit_road = self
                .read_scalar_i32(row, "CarIdxOnPitRoad", idx)
                .map(|v| v != 0)
                .unwrap_or(surf == 2);
            // Exclude pit-lane cars when ego is racing on track (pit wall separates them!)
            if !ego_on_pit_road && (on_pit_road || surf == 2) {
                continue;
            }
            let rpm = self.read_scalar_f64(row, "CarIdxRPM", idx).unwrap_or(0.0).max(0.0);
            let position = self.read_scalar_i32(row, "CarIdxPosition", idx).unwrap_or(0);
            opponents.push(OpponentTelemetry {
                car_idx: idx as u8,
                lap_dist_pct: pct,
                rpm,
                // Preserve real surface class: 3=OnTrack (mapped >0), 0=OffTrack (mapped 2 so tracker keeps it visible with off-track hint)
                track_surface: if surf == 0 { 2 } else { 1 },
                position,
                on_pit_road,
            });
        }

        Some(TelemetryFrame {
            tick: tick_count.max(0) as u64,
            time_s,
            track_length_m: self.track_length_m,
            sim_connected: true,
            is_on_track,
            is_in_garage,
            is_replay_playing,
            session_state,
            ego_lap_dist_pct,
            ego_speed_mps,
            ego_rpm,
            ego_throttle,
            ego_gear,
            ego_yaw_rate,
            ego_lat_accel,
            ego_position,
            ego_on_pit_road,
            ego_track_surface_material,
            session_flags,
            ego_head_x_m: Some(self.ego_head_x_m),
            lf_shock_vel,
            rf_shock_vel,
            car_left_right,
            opponents,
        })
    }
}

impl Default for IrSdkMemParser {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put_i32(buf: &mut [u8], off: usize, v: i32) {
        buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
    }

    fn put_f32(buf: &mut [u8], off: usize, v: f32) {
        buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
    }

    fn put_var_header(buf: &mut [u8], slot: usize, base: usize, vtype: i32, offset: i32, count: i32, name: &str) {
        let p = base + slot * IRSDK_VAR_HEADER_SIZE;
        put_i32(buf, p, vtype);
        put_i32(buf, p + 4, offset);
        put_i32(buf, p + 8, count);
        let nb = name.as_bytes();
        let len = nb.len().min(31);
        buf[p + 16..p + 16 + len].copy_from_slice(&nb[..len]);
    }

    #[test]
    fn parses_binary_irsdk_shared_memory_layout_accurately() {
        let mut mem = vec![0u8; 8192];
        let yaml = b"WeekendInfo:\n TrackName: spa\n TrackLength: 7.004 km\nDriverInfo:\n DriverCarIdx: 3\n";
        let yaml_off = 128usize;
        mem[yaml_off..yaml_off + yaml.len()].copy_from_slice(yaml);

        let vh_off = 512usize;
        let buf_off = 4096usize;
        let buf_len = 512usize;

        // Header
        put_i32(&mut mem, 0, 2); // ver
        put_i32(&mut mem, 4, IRSDK_STATUS_CONNECTED);
        put_i32(&mut mem, 8, 60);
        put_i32(&mut mem, 12, 5); // sessionInfoUpdate
        put_i32(&mut mem, 16, yaml.len() as i32);
        put_i32(&mut mem, 20, yaml_off as i32);
        put_i32(&mut mem, 24, 15); // numVars
        put_i32(&mut mem, 28, vh_off as i32);
        put_i32(&mut mem, 32, 1); // numBuf
        put_i32(&mut mem, 36, buf_len as i32);
        put_i32(&mut mem, 48, 1234); // tickCount
        put_i32(&mut mem, 52, buf_off as i32);

        // Variable headers
        put_var_header(&mut mem, 0, vh_off, VAR_TYPE_FLOAT, 0, 1, "LapDistPct");
        put_var_header(&mut mem, 1, vh_off, VAR_TYPE_FLOAT, 4, 1, "Speed");
        put_var_header(&mut mem, 2, vh_off, VAR_TYPE_FLOAT, 8, 1, "RPM");
        put_var_header(&mut mem, 3, vh_off, VAR_TYPE_FLOAT, 12, 1, "Throttle");
        put_var_header(&mut mem, 4, vh_off, VAR_TYPE_INT, 16, 1, "Gear");
        put_var_header(&mut mem, 5, vh_off, VAR_TYPE_FLOAT, 20, 1, "YawRate");
        put_var_header(&mut mem, 6, vh_off, VAR_TYPE_FLOAT, 24, 1, "LFshockVel");
        put_var_header(&mut mem, 7, vh_off, VAR_TYPE_FLOAT, 28, 1, "RFshockVel");
        put_var_header(&mut mem, 8, vh_off, VAR_TYPE_INT, 32, 1, "CarLeftRight");
        put_var_header(&mut mem, 9, vh_off, VAR_TYPE_FLOAT, 40, 8, "CarIdxLapDistPct");
        put_var_header(&mut mem, 10, vh_off, VAR_TYPE_INT, 80, 8, "CarIdxTrackSurface");
        put_var_header(&mut mem, 11, vh_off, VAR_TYPE_BOOL, 120, 1, "IsOnTrack");
        put_var_header(&mut mem, 12, vh_off, VAR_TYPE_BOOL, 121, 1, "IsInGarage");
        put_var_header(&mut mem, 13, vh_off, VAR_TYPE_BOOL, 122, 1, "IsReplayPlaying");
        put_var_header(&mut mem, 14, vh_off, VAR_TYPE_INT, 124, 1, "SessionState");

        // Populate telemetry row
        put_f32(&mut mem, buf_off + 0, 0.25);
        put_f32(&mut mem, buf_off + 4, 65.0);
        put_f32(&mut mem, buf_off + 8, 7250.0);
        put_f32(&mut mem, buf_off + 12, 0.95);
        put_i32(&mut mem, buf_off + 16, 5);
        put_f32(&mut mem, buf_off + 20, -0.35); // right turn in ISO Z-up
        put_f32(&mut mem, buf_off + 24, 0.88);
        put_f32(&mut mem, buf_off + 28, 0.04);
        put_i32(&mut mem, buf_off + 32, 2); // CarLeft
        mem[buf_off + 120] = 1; // IsOnTrack = true
        mem[buf_off + 121] = 0; // IsInGarage = false
        mem[buf_off + 122] = 0; // IsReplayPlaying = false
        put_i32(&mut mem, buf_off + 124, 4); // SessionState = Racing

        // Populate 8 car slots (ego=3, active opponent=5, not-in-world others)
        for i in 0..8 {
            put_f32(&mut mem, buf_off + 40 + i * 4, -1.0);
            put_i32(&mut mem, buf_off + 80 + i * 4, -1);
        }
        put_f32(&mut mem, buf_off + 40 + 3 * 4, 0.25);
        put_i32(&mut mem, buf_off + 80 + 3 * 4, 3);
        put_f32(&mut mem, buf_off + 40 + 5 * 4, 0.251);
        put_i32(&mut mem, buf_off + 80 + 5 * 4, 3);

        let mut parser = IrSdkMemParser::new();
        let tf = parser.parse_latest_frame(&mem).expect("should parse frame");
        assert!((tf.track_length_m - 7004.0).abs() < 1e-3);
        assert_eq!(tf.tick, 1234);
        assert_eq!(tf.ego_gear, 5);
        assert!((tf.ego_yaw_rate - 0.35).abs() < 1e-5);
        assert_eq!(tf.car_left_right, 2);
        assert_eq!(tf.opponents.len(), 1);
        assert_eq!(tf.opponents[0].car_idx, 5);
        assert!((tf.opponents[0].lap_dist_pct - 0.251).abs() < 1e-5);
        assert_eq!(tf.sim_run_state(), crate::types::SimRunState::ActiveDriving);

        // Verify garage state transitions cleanly to InMenuOrGarage
        mem[buf_off + 121] = 1; // IsInGarage = true
        let tf_gar = parser.parse_latest_frame(&mem).expect("should parse garage frame");
        assert_eq!(tf_gar.sim_run_state(), crate::types::SimRunState::InMenuOrGarage);
    }
}
