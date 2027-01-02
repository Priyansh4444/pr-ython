//! Compression to the very bytes that zlib gives, which programs measure and compare. The work is
//! done by `blood/deflate`, written in Blood; this file only hands it the buffers.

unsafe extern "C" {
    fn prython_deflate_compress(data: *const u8, len: usize, level: u8, out: *mut u8, room: usize) -> i64;
    fn prython_deflate_bound(n: u64) -> u64;
    fn prython_deflate_adler(data: *const u8, len: usize) -> u32;
}

/// The compressed bytes without a header. The level is from 1 to 9.
pub fn compress(data: &[u8], level: u8) -> Vec<u8> {
    // SAFETY: a plain function of a number.
    let bound = unsafe { prython_deflate_bound(u64::try_from(data.len()).unwrap_or(u64::MAX)) };
    let mut room = usize::try_from(bound).unwrap_or(usize::MAX).max(8);
    loop {
        let mut out: Vec<u8> = Vec::with_capacity(room);
        // SAFETY: `data` and the `room` bytes of spare capacity are valid and disjoint; Blood
        // only writes to `out`.
        let written = unsafe { prython_deflate_compress(data.as_ptr(), data.len(), level, out.as_mut_ptr(), room) };
        if let Ok(written) = usize::try_from(written) {
            // SAFETY: Blood wrote the first `written` bytes, and `written <= room`.
            unsafe { out.set_len(written.min(room)) };
            return out;
        }
        // Too small: the first 8 bytes hold the room needed. The bound makes this unreachable.
        let mut head = [0_u8; 8];
        // SAFETY: `room` is at least 8, and Blood wrote these bytes before refusing.
        unsafe { std::ptr::copy_nonoverlapping(out.as_ptr(), head.as_mut_ptr(), head.len()) };
        room = usize::try_from(u64::from_le_bytes(head)).unwrap_or(usize::MAX).max(room.saturating_mul(2));
    }
}

/// The checksum at the end of a zlib stream.
pub fn adler(data: &[u8]) -> u32 {
    // SAFETY: `data` is valid for its length.
    unsafe { prython_deflate_adler(data.as_ptr(), data.len()) }
}
