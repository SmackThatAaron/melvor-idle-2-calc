//! Compare cached lookup against the original per-level game formulas.
use mi2_sim::skills::{
    agility_technique_level_from_xp, agility_technique_xp_for_level, hunting_journal_level_from_xp,
    hunting_journal_xp_for_level, standard_level_from_xp, standard_xp_for_level,
};

fn check_curve(
    threshold: fn(u32) -> f64,
    level: fn(f64, u32) -> u32,
    reference: impl Fn(u32) -> f64,
) {
    for xp in [0., -1., f64::NAN, f64::NEG_INFINITY, f64::INFINITY] {
        assert_eq!(level(xp, 120), 1);
    }
    for cap in [0, 1, 25, 40, 50, 99, 120, 121, 150] {
        for n in 0..=150 {
            let expected = reference(n);
            assert_eq!(threshold(n).to_bits(), expected.to_bits(), "level {n}");
            for xp in [expected - 0.25, expected, expected + 0.25] {
                let mut direct = 1;
                for next in 2..=cap {
                    if reference(next) > xp {
                        break;
                    }
                    direct = next;
                }
                assert_eq!(level(xp, cap), direct, "xp {xp}, cap {cap}");
            }
        }
    }
}

#[test]
fn exact_levels_at_every_rounded_boundary_and_custom_caps() {
    let base = 2_f64.powf(1. / 7.);
    check_curve(standard_xp_for_level, standard_level_from_xp, |level| {
        let sum = (1..level)
            .map(|i| (f64::from(i) + 300.0 * base.powi(i as i32)).floor())
            .sum::<f64>();
        (0.25 * sum).floor().max(0.)
    });
    check_curve(
        hunting_journal_xp_for_level,
        hunting_journal_level_from_xp,
        |n| {
            if n <= 1 {
                return 0.;
            }
            let l = f64::from(n);
            ((1.0 / 12.0) * (l * l - l + 100.0 * ((2.0_f64.powf(l / 3.5) - base) / (base - 1.0))))
                .floor()
        },
    );
    check_curve(
        agility_technique_xp_for_level,
        agility_technique_level_from_xp,
        |n| {
            if n <= 1 {
                return 0.;
            }
            let l = f64::from(n);
            let k = 2_f64.powf(1. / 3.25);
            ((1.0 / 6.0) * (l * l - l + 600.0 * ((2.0_f64.powf(l / 3.25) - k) / (k - 1.0)))).floor()
        },
    );
}
