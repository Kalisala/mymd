//! MSI custom action: sets `CpuSupported=1` when this CPU has every feature the x64 release is
//! built with. Keep the mask in sync with `target-feature` in `.cargo/config.toml`.
//!
//! Compiled by `build-msi.ps1` with plain `rustc`, so it targets baseline x86-64 and can run on
//! the CPUs it has to reject. `core` only, so the DLL imports nothing but msi.dll.
#![no_std]
#![allow(unused_unsafe)]

use core::arch::x86_64::__cpuid;

const CMPXCHG16B: u32 = 1 << 13;
const SSE4_2: u32 = 1 << 20;
const POPCNT: u32 = 1 << 23;
const REQUIRED_ECX: u32 = CMPXCHG16B | SSE4_2 | POPCNT;

#[link(name = "msi", kind = "raw-dylib")]
unsafe extern "system" {
    fn MsiSetPropertyW(install: u32, name: *const u16, value: *const u16) -> u32;
}

const fn wide<const N: usize>(ascii: &[u8; N]) -> [u16; N] {
    let mut out = [0; N];
    let mut i = 0;
    while i < N {
        out[i] = ascii[i] as u16;
        i += 1;
    }
    out
}

static NAME: [u16; 13] = wide(b"CpuSupported\0");
static YES: [u16; 2] = wide(b"1\0");

#[unsafe(no_mangle)]
pub extern "system" fn CheckCpu(install: u32) -> u32 {
    let ecx = unsafe { __cpuid(1) }.ecx;
    if !cfg!(simulate_unsupported) && ecx & REQUIRED_ECX == REQUIRED_ECX {
        unsafe { MsiSetPropertyW(install, NAME.as_ptr(), YES.as_ptr()) }
    } else {
        0 // Leave the property unset; the launch condition blocks the install.
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {}
}
