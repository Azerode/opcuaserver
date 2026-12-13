//! 0.1: the severity of a StatusCode.

pub const GOOD: u32 = 0;
pub const GOOD_NO_DATA: u32 = 0x00A5_0000;
pub const UNCERTAIN: u32 = 0x4000_0000;
pub const BAD: u32 = 0x8000_0000;

// 0.1
pub fn is_good(code: u32) -> bool {
    code & 0xC000_0000 == 0
}
