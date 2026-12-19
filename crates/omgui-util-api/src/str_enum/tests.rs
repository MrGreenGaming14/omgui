crate::str_enum! { Mode { Fast => "fast", Slow => "slow" } }

#[test]
fn variants_round_trip_through_every_form() {
    assert_eq!((Mode::COUNT, Mode::VALUES), (2, &["fast", "slow"][..]));
    for (i, &v) in Mode::ALL.iter().enumerate() {
        assert_eq!((v as usize, v.to_string().parse::<Mode>()), (i, Ok(v)));
        let json = serde_json::to_string(&v).unwrap();
        assert_eq!((json.clone(), serde_json::from_str::<Mode>(&json).unwrap()), (format!("\"{v}\""), v));
    }
    assert!("Fast".parse::<Mode>().is_err() && serde_json::from_str::<Mode>("\"nope\"").is_err());
}
