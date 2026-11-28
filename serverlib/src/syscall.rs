use core::arch::asm;

use crate::abi;

pub unsafe fn syscall(number: usize, args: [usize; 6]) -> usize {
    let result;
    unsafe {
        asm!(
            "ecall",
            in("a7") number,
            inlateout("a0") args[0] => result,
            in("a1") args[1],
            in("a2") args[2],
            in("a3") args[3],
            in("a4") args[4],
            in("a5") args[5],
            options(nostack),
        );
    }
    result
}

// so server can exit on failure
pub fn exit(status: i32) -> ! {
    unsafe { syscall(abi::SYS_EXIT, [status as usize, 0, 0, 0, 0, 0]) };
    loop {
        core::hint::spin_loop()
    }
}
