use super::*;

fn config(text: &str) -> Config { text.parse::<Table>().unwrap().try_into().unwrap() }

#[test]
fn reduce_motion_is_system_unless_set_and_only_saved_when_set() {
    assert_eq!(Config::default().reduce_motion, None);
    assert!(!toml::to_string(&Config::default()).unwrap().contains("reduce_motion"));
    for (text, expected) in [("reduce_motion = true", Some(true)), ("reduce_motion = false", Some(false))] {
        let loaded = config(text);
        assert_eq!(loaded.reduce_motion, expected);
        assert!(toml::to_string(&loaded).unwrap().contains(text), "{text} survives a save");
    }
}
