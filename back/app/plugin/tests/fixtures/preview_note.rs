#![no_std]

use core::{panic::PanicInfo, ptr, slice, str};

const CAPACITY: usize = 16 * 1024;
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
pub extern "C" fn galaris_preview(pointer: usize, length: usize, capacity: usize) -> i32 {
    let buffer = ptr::addr_of_mut!(BUFFER).cast::<u8>();
    if pointer != buffer as usize || length > capacity || capacity > CAPACITY {
        return -1;
    }
    // The host initializes the first `length` bytes of this module's buffer.
    let note = unsafe { slice::from_raw_parts_mut(buffer, length) };
    if str::from_utf8(note).is_err() {
        return -1;
    }
    note.make_ascii_uppercase();
    length as i32
}
