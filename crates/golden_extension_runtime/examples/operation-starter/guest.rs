fn retain(bytes: Vec<u8>) -> u32 {
    Box::leak(bytes.into_boxed_slice()).as_mut_ptr() as u32
}

#[unsafe(no_mangle)]
pub extern "C" fn golden_alloc(length: u32) -> u32 {
    retain(vec![0; length as usize])
}

/// # Safety
///
/// The caller supplies the input buffer allocated by `golden_alloc` for this invocation.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn increment(offset: u32, length: u32) -> u64 {
    // SAFETY: Golden initialized these bytes in the allocated input buffer.
    let input = unsafe { std::slice::from_raw_parts(offset as *const u8, length as usize) };
    let response = std::str::from_utf8(input)
        .ok()
        .and_then(|input| input.trim().parse::<i32>().ok())
        .map_or_else(|| "null".to_owned(), |value| value.saturating_add(1).to_string())
        .into_bytes();
    let length = response.len() as u32;
    let offset = retain(response);
    (u64::from(offset) << 32) | u64::from(length)
}
