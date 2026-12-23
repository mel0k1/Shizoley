use core::fmt;
use spin::{Lazy, Mutex};
use uart_16550::{backend::PioBackend, Config, Uart16550Tty};
use x86_64::instructions::interrupts;
pub static SERIAL1: Lazy<Mutex<Uart16550Tty<PioBackend>>> = Lazy::new(|| {
    Mutex::new(unsafe {
        Uart16550Tty::new_port(0x3F8, Config::default()).expect("uart init failed")
    })
});
pub fn _print(args: fmt::Arguments) {
    use core::fmt::Write;
    interrupts::without_interrupts(|| {
        SERIAL1.lock().write_fmt(args).expect("serial print failed");
    });
}
pub fn raw_com1(s: &[u8]) {
    for &b in s {
        unsafe {
            let lsr: u8;
            core::arch::asm!(
                "in al, dx",
                lateout("al") lsr,
                in("dx") 0x3FDu16,
                options(nomem, nostack)
            );
            if lsr & 0x20 == 0 {
                for _ in 0..2000 {
                    core::arch::asm!("pause", options(nomem, nostack));
                    let x: u8;
                    core::arch::asm!(
                        "in al, dx",
                        lateout("al") x,
                        in("dx") 0x3FDu16,
                        options(nomem, nostack)
                    );
                    if x & 0x20 != 0 {
                        break;
                    }
                }
            }
            core::arch::asm!(
                "out dx, al",
                in("al") b,
                in("dx") 0x3F8u16,
                options(nomem, nostack)
            );
        }
    }
}

pub fn put_byte(b: u8) {
    interrupts::without_interrupts(|| {
        let bytes: &[u8] = if b == b'\n' { b"\r\n" } else { &[b] };
        SERIAL1.lock().inner_mut().send_bytes_exact(bytes);
    });
}
#[macro_export]
macro_rules! serial_print {
    ($($arg:tt)*) => {
        $crate::serial::_print(format_args!($($arg)*))
    };
}
#[macro_export]
macro_rules! serial_println {
    () => {
        $crate::serial_print!("\n")
    };
    ($($arg:tt)*) => {
        $crate::serial_print!("{}\n", format_args!($($arg)*))
    };
}
