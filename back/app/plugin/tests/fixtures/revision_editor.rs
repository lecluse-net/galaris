//! A bounded pass-through codec for the signed release lifecycle fixture.

#![no_std]

use core::{panic::PanicInfo, ptr};

const CAPACITY: usize = 4096;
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
    if pointer == ptr::addr_of!(BUFFER) as usize && length <= CAPACITY {
        0
    } else {
        -1
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn galaris_extract(pointer: usize, length: usize, capacity: usize) -> i32 {
    if length <= capacity && capacity <= CAPACITY && galaris_validate(pointer, length) == 0 {
        length as i32
    } else {
        -1
    }
}
