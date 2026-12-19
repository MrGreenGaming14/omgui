use omgui_core::DomEdit;
use super::writes_private_record;
use omgui_core_api::{Dom, Draft, ElementKind as K, Value, attr};

#[test]
fn native_record_identity_is_owner_managed() {
    let mut dom = Dom::new();
    let attrs = [(attr::ID, "s".into()), (attr::NODE, "owner".into()), (attr::HARNESS, "opencode".into()), (attr::CREATED, Value::Int(1))];
    let root = dom.commit(Draft::insert(omgui_core_api::DOCUMENT, K::Session, attrs, ""), 1).unwrap().node;
    for kind in ["message", "part"] {
        let insert = Draft::insert(root, K::Ext, [(attr::HARNESS, "opencode"), (attr::TYPE, kind)], "{}");
        assert!(writes_private_record(&insert, &dom));
        let record = dom.commit(insert, 2).unwrap().node;
        assert!(writes_private_record(&Draft::clear(record, attr::HARNESS), &dom));
        assert!(writes_private_record(&Draft::set_text(record, "{}"), &dom));
        let other = Draft::insert(root, K::Ext, [(attr::HARNESS, "other"), (attr::TYPE, kind)], "public");
        assert!(!writes_private_record(&other, &dom));
        let public = dom.commit(other, 3).unwrap().node;
        assert!(!writes_private_record(&Draft::append(public, " text"), &dom));
        assert!(writes_private_record(&Draft::set(public, attr::HARNESS, "opencode"), &dom));
    }
}
