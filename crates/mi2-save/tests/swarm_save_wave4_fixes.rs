use std::time::Instant;

use mi2_save::decoder::{standard_level_from_xp, standard_xp_for_level};

#[test]
fn standard_xp_and_level_guard_overflow_and_non_finite_thresholds() {
    // Baseline sanity on normal levels.
    assert_eq!(standard_xp_for_level(0), 0.0);
    assert_eq!(standard_xp_for_level(1), 0.0);
    assert_eq!(standard_xp_for_level(2), 83.0);
    assert_eq!(standard_xp_for_level(99), 13_034_427.0);
    assert_eq!(standard_level_from_xp(13_034_427.0, 99), 99);

    // Extreme u32 levels must return +inf immediately without looping 2^32 times or wrapping i32.
    let start = Instant::now();
    assert_eq!(standard_xp_for_level(u32::MAX), f64::INFINITY);
    assert_eq!(standard_xp_for_level(i32::MAX as u32 + 100), f64::INFINITY);
    assert_eq!(standard_xp_for_level(100_000), f64::INFINITY);

    // Extreme XP and level_cap = u32::MAX must stop as soon as threshold overflows to non-finite.
    let max_lvl = standard_level_from_xp(f64::MAX, u32::MAX);
    let elapsed = start.elapsed();
    assert!(
        elapsed.as_secs() < 2,
        "overflowing XP curve queries must finish rapidly, took {elapsed:?}"
    );
    assert!(max_lvl > 100 && max_lvl < 10_000, "got max_lvl={max_lvl}");
    assert!(standard_xp_for_level(max_lvl).is_finite());
    assert!(!standard_xp_for_level(max_lvl + 1).is_finite());
}
