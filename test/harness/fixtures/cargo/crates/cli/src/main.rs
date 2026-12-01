/// Prints digests from both library crates so the output pins every crate in the workspace.
fn main() {
    let input = b"bsmr-harness-cargo";
    println!("fnv1a={:016x}", harness_core::fnv1a(input));
    println!("crc32={:08x}", harness_gen::crc32(input));
}
