//! Exercise 0.1: status::is_good (src/status.rs).

use foundations::status::*;

#[test]
fn only_the_severity_bits_decide() {
    assert!(is_good(GOOD));
    assert!(is_good(GOOD_NO_DATA), "GoodNoData has a sub-code but is good");
    assert!(is_good(0x0000_0400), "info bits do not change the severity");
    assert!(is_good(0x3FFF_FFFF));
    assert!(!is_good(UNCERTAIN));
    assert!(!is_good(0x40A5_0000));
    assert!(!is_good(BAD));
    assert!(!is_good(0x8034_0000));
    assert!(!is_good(0xC000_0000), "the reserved severity 11 is not good");
    assert!(!is_good(u32::MAX));
}
