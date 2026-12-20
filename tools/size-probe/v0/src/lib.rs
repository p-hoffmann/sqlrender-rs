//! Empty cdylib: the floor.
#[no_mangle]
pub extern "C" fn probe(p: *const u8, n: usize) -> usize {
    let s = unsafe { std::slice::from_raw_parts(p, n) };
    String::from_utf8_lossy(s).to_uppercase().len()
}
