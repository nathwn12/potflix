use tear_pbt::prelude::*;
use titleclean::{java_length, trunc};

#[tear_pbt::test]
fn trunc_length_bound_and_short_unchanged() {
    let input = gens::tuple((
        gens::string_of(gens::char_range('a'..='z'), 0..=12),
        gens::usize_range(1..=8),
    ));
    property(input, |cx, (s, n)| {
        cx.collect(if java_length(&s) <= n {
            "short"
        } else {
            "truncated"
        });
        let out = trunc(&s, n);
        prop_assert!(
            java_length(&out) <= n,
            "length_bound: trunc({s:?}, {n}) = {out:?} exceeds {n} UTF-16 units"
        );
        if java_length(&s) <= n {
            prop_assert_eq!(&out, &s, "short_unchanged");
        } else {
            prop_assert!(
                out.ends_with('\u{2026}'),
                "truncated_suffix: trunc({s:?}, {n}) = {out:?} lacks ellipsis"
            );
        }
    })
    .check();
}
