//! Sudokoo SK700V 64-byte USB HID device driver (`VID = 0x381C`, `PID = 0x0003`).
//!
//! All SK700V HID reports are zero-padded to **64 bytes** starting with Report ID `0x10`:
//!
//! ```text
//! Control (Display ON/OFF, 9 bytes + 55 zero bytes):
//!   [0]=0x10  [1..=3]=68 01 09  [4]=0x02  [5]=0x03  [6]=state(01|00)  [7]=csum  [8]=0x16
//!
//! Telemetry (20 bytes + 44 zero bytes):
//!   [0]=0x10  [1..=3]=68 01 09  [4]=0x0D  [5]=0x01  [6]=0x02(active)
//!   [7..=8]=power_w (BE u16)  [9]=power_bar_pct (u8)  [10]=unit(00=C|01=F)
//!   [11..=14]=temp (BE IEEE-754 f32)  [15]=usage_pct (u8)  [16..=17]=freq_mhz (BE u16)
//!   [18]=sum(pkt[1..18]) & 0xFF  [19]=0x16  [20..=63]=0x00
//! ```

use anyhow::Result;

use crate::sensors::Telemetry;

use super::{DeviceDriver, DeviceSpec, SUDOKOO_VID, TempUnit, pad_report};

/// Hardware specification for the Sudokoo SK700V.
///
/// Power bar is scaled 0..100 against `power_bar_max_w` (integer floor: `power * 100 / max`).
/// MasterCraft captures on Ryzen 9800X3D (120W TDP * 1.3) match 156 W; 160 W is a safe default.
pub const SPEC: DeviceSpec = DeviceSpec {
    name: "Sudokoo SK700V",
    protocol: "sk700v",
    vid: SUDOKOO_VID,
    pid: 0x0003,
    enabled: true,
    verified: true,
    report_id: 0x10,
    report_length: 64,
    power_bar_max_w: 160,
    default_temp_unit: TempUnit::C,
    usage_page: None,
    interface_number: None,
};

const INIT_FRAME: &[u8] = &[0x10, 0x68, 0x01, 0x09, 0x02, 0x03, 0x01, 0x78, 0x16];
const SHUTDOWN_FRAME: &[u8] = &[0x10, 0x68, 0x01, 0x09, 0x02, 0x03, 0x00, 0x77, 0x16];

/// Device driver for the Sudokoo SK700V digital segmented cooler display.
pub struct Sk700vDriver;

impl DeviceDriver for Sk700vDriver {
    fn spec(&self) -> &'static DeviceSpec {
        &SPEC
    }

    fn init_reports(&self) -> Result<Vec<Vec<u8>>> {
        Ok(vec![pad_report(INIT_FRAME, SPEC.report_length)?])
    }

    fn shutdown_reports(&self) -> Result<Vec<Vec<u8>>> {
        Ok(vec![pad_report(SHUTDOWN_FRAME, SPEC.report_length)?])
    }

    fn encode_telemetry(&self, telemetry: &Telemetry, unit: TempUnit) -> Result<Vec<Vec<u8>>> {
        let frame = encode_packet(telemetry, SPEC.power_bar_max_w, unit);
        Ok(vec![frame[..SPEC.report_length].to_vec()])
    }
}

/// Computes the 8-bit checksum over bytes `1..18` (excluding byte `0`, the HID Report ID).
pub fn compute_checksum(frame: &[u8]) -> u8 {
    frame
        .get(1..18)
        .unwrap_or_default()
        .iter()
        .fold(0u8, |acc, &b| acc.wrapping_add(b))
}

/// Encodes a [`Telemetry`] sample into the raw 64-byte SK700V HID report.
pub fn encode_packet(telemetry: &Telemetry, power_bar_max_w: u16, unit: TempUnit) -> [u8; 64] {
    let mut pkt = [0u8; 64];

    // Header + payload length (13 bytes) + telemetry command (active).
    pkt[0] = SPEC.report_id;
    pkt[1] = 0x68;
    pkt[2] = 0x01;
    pkt[3] = 0x09;
    pkt[4] = 0x0D;
    pkt[5] = 0x01;
    pkt[6] = 0x02;

    // Package power (W) and 0..100% power bar segment.
    let power_w = telemetry.cpu_power_w.min(999);
    pkt[7..9].copy_from_slice(&power_w.to_be_bytes());
    let max_w = u32::from(power_bar_max_w.max(1));
    let power_bar_pct = ((u32::from(power_w) * 100) / max_w).min(100) as u8;
    pkt[9] = power_bar_pct;

    // Temperature unit flag and IEEE-754 big-endian temperature float.
    let temp_c = if telemetry.cpu_temp_c.is_finite() {
        telemetry.cpu_temp_c
    } else {
        0.0
    };
    let unit_flag = match unit {
        TempUnit::C => 0x00u8,
        TempUnit::F => 0x01u8,
    };
    let temp_val = unit.from_celsius(temp_c);
    pkt[10] = unit_flag;
    pkt[11..15].copy_from_slice(&temp_val.to_be_bytes());

    // CPU utilization (%) and effective clock speed (MHz).
    pkt[15] = telemetry.cpu_usage_pct.min(100);
    pkt[16..18].copy_from_slice(&telemetry.cpu_freq_mhz.to_be_bytes());

    // 8-bit frame checksum (excluding Report ID) and terminator byte.
    pkt[18] = compute_checksum(&pkt);
    pkt[19] = 0x16;

    pkt
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode_hex_packet(hex: &str) -> [u8; 64] {
        let mut packet = [0; 64];
        let hex: String = hex.split_whitespace().collect();
        let (pairs, remainder) = hex.as_bytes().as_chunks::<2>();
        assert!(!pairs.is_empty() && remainder.is_empty() && pairs.len() <= packet.len());
        for (byte, pair) in packet.iter_mut().zip(pairs) {
            *byte = u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap();
        }
        packet
    }

    #[test]
    fn matches_captured_sk700v_packets_byte_for_byte() {
        // MasterCraft USB HID captures were recorded on a Ryzen 9800X3D
        // using floor(power_w * 100 / 156) for the power bar byte.
        let samples = [
            (
                Telemetry {
                    cpu_power_w: 40,
                    cpu_temp_c: 47.0,
                    cpu_usage_pct: 16,
                    cpu_freq_mhz: 5025,
                },
                "106801090d010200281900423c00001013a10516",
            ),
            (
                Telemetry {
                    cpu_power_w: 51,
                    cpu_temp_c: 48.0,
                    cpu_usage_pct: 20,
                    cpu_freq_mhz: 5025,
                },
                "106801090d010200332000424000001413a11f16",
            ),
            (
                Telemetry {
                    cpu_power_w: 50,
                    cpu_temp_c: 48.0,
                    cpu_usage_pct: 20,
                    cpu_freq_mhz: 5025,
                },
                "106801090d010200322000424000001413a11e16",
            ),
            (
                Telemetry {
                    cpu_power_w: 52,
                    cpu_temp_c: 49.0,
                    cpu_usage_pct: 19,
                    cpu_freq_mhz: 5225,
                },
                "106801090d01020034210042440000131469ed16",
            ),
            (
                Telemetry {
                    cpu_power_w: 55,
                    cpu_temp_c: 49.0,
                    cpu_usage_pct: 22,
                    cpu_freq_mhz: 5225,
                },
                "106801090d01020037230042440000161469f516",
            ),
            (
                Telemetry {
                    cpu_power_w: 67,
                    cpu_temp_c: 53.0,
                    cpu_usage_pct: 80,
                    cpu_freq_mhz: 5005,
                },
                "106801090d010200432a004254000050138d7516",
            ),
            (
                Telemetry {
                    cpu_power_w: 78,
                    cpu_temp_c: 56.0,
                    cpu_usage_pct: 97,
                    cpu_freq_mhz: 4960,
                },
                "106801090d0102004e3200426000006113607816",
            ),
            (
                Telemetry {
                    cpu_power_w: 77,
                    cpu_temp_c: 65.0,
                    cpu_usage_pct: 89,
                    cpu_freq_mhz: 4935,
                },
                "106801090d0102004d3100428200005913477716",
            ),
        ];

        for (telemetry, expected_short_hex) in samples {
            let expected = decode_hex_packet(expected_short_hex);
            let packet = encode_packet(&telemetry, 156, TempUnit::C);
            assert_eq!(packet, expected, "mismatch for {telemetry:?}");
        }
    }

    #[test]
    fn driver_uses_160_watt_power_bar_scale() {
        // At 50 W the captured 156 W scale gives 32%, while the driver sends 31%.
        let telemetry = Telemetry {
            cpu_power_w: 50,
            cpu_temp_c: 48.0,
            cpu_usage_pct: 20,
            cpu_freq_mhz: 5025,
        };
        let reports = Sk700vDriver
            .encode_telemetry(&telemetry, TempUnit::C)
            .unwrap();
        let expected = decode_hex_packet("106801090d010200321f00424000001413a11d16");
        assert_eq!(reports, vec![expected.to_vec()]);
    }

    #[test]
    fn matches_max_values_packet() {
        // Boundary frame verification: 999W (0x03E7), 100% power bar, 99.0C (BE f32),
        // 100% load, 9995 MHz (0x270B).
        let telemetry = Telemetry {
            cpu_power_w: 999,
            cpu_temp_c: 99.0,
            cpu_usage_pct: 100,
            cpu_freq_mhz: 9995,
        };
        let reports = Sk700vDriver
            .encode_telemetry(&telemetry, TempUnit::C)
            .unwrap();

        // Sum of bytes [1..18]:
        // 0x68 + 0x01 + 0x09 + 0x0d + 0x01 + 0x02 + 0x03 + 0xe7 + 0x64 + 0x00
        // + 0x42 + 0xc6 + 0x00 + 0x00 + 0x64 + 0x27 + 0x0b = 0x36E -> 0x6E
        let expected = decode_hex_packet("106801090d010203e7640042c6000064270b6e16");
        assert_eq!(reports[0], expected);
    }

    #[test]
    fn encodes_fahrenheit_flag_and_conversion() {
        let telemetry = Telemetry {
            cpu_power_w: 0,
            cpu_temp_c: 25.0, // 77.0 F -> 0x429a0000
            cpu_usage_pct: 5,
            cpu_freq_mhz: 3600,
        };
        let pkt = encode_packet(&telemetry, 160, TempUnit::F);
        assert_eq!(pkt[10], 0x01);
        assert_eq!(&pkt[11..15], &77.0f32.to_be_bytes());
        assert_eq!(pkt[18], compute_checksum(&pkt));
        assert_eq!(pkt[19], 0x16);
    }

    #[test]
    fn init_and_shutdown_packets_have_valid_checksums_and_padding() {
        let init = Sk700vDriver.init_reports().unwrap();
        let off = Sk700vDriver.shutdown_reports().unwrap();

        assert_eq!(init.len(), 1);
        assert_eq!(off.len(), 1);
        assert_eq!(init[0].len(), 64);
        assert_eq!(off[0].len(), 64);

        let init_csum = init[0][1..7].iter().fold(0u8, |a, &b| a.wrapping_add(b));
        let off_csum = off[0][1..7].iter().fold(0u8, |a, &b| a.wrapping_add(b));
        assert_eq!(init_csum, init[0][7]);
        assert_eq!(off_csum, off[0][7]);
        assert!(init[0][9..].iter().all(|&b| b == 0));
        assert!(off[0][9..].iter().all(|&b| b == 0));
    }
}
