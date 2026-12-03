#![no_std]

use core::{panic::PanicInfo, ptr, slice, str};

const CAPACITY: usize = 16 * 1024;
const PREFIX: &[u8] = b"NOTE\x01\xff";
static mut BUFFER: [u8; CAPACITY] = [0; CAPACITY];

#[panic_handler]
fn panic(_: &PanicInfo<'_>) -> ! {
    core::arch::wasm32::unreachable()
}

#[unsafe(no_mangle)]
pub extern "C" fn galaris_allocate(capacity: usize) -> i32 {
    if capacity > CAPACITY {
        return -1;
    }
    ptr::addr_of_mut!(BUFFER) as i32
}

#[unsafe(no_mangle)]
pub extern "C" fn galaris_validate(pointer: usize, length: usize) -> i32 {
    let buffer = ptr::addr_of!(BUFFER).cast::<u8>();
    if pointer != buffer as usize || length > CAPACITY {
        return -1;
    }
    // The host initializes the first `length` bytes before calling this export.
    let note = unsafe { slice::from_raw_parts(buffer, length) };
    match note.strip_prefix(PREFIX) {
        Some(body) if str::from_utf8(body).is_ok() => 0,
        _ => -1,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn galaris_extract(pointer: usize, length: usize, capacity: usize) -> i32 {
    if length > capacity || capacity > CAPACITY || galaris_validate(pointer, length) != 0 {
        return -1;
    }
    let buffer = ptr::addr_of_mut!(BUFFER).cast::<u8>();
    let note = unsafe { slice::from_raw_parts_mut(buffer, length) };
    note.copy_within(PREFIX.len().., 0);
    (length - PREFIX.len()) as i32
}
