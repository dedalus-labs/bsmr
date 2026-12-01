include!(concat!(env!("OUT_DIR"), "/table.rs"));

/// Computes CRC-32 with the table the build script generated.
pub fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for byte in data {
        crc = CRC_TABLE[((crc ^ u32::from(*byte)) & 0xff) as usize] ^ (crc >> 8);
    }
    !crc
}
