use crate::hub::Origin;
use omgui_core_api::{Draft, ElementKind, SurfaceStatus, Value, attr};
use omgui_core_api::NodeId;
use omgui_contracts_base::surface::SurfaceInfo;

pub fn opened(parent: NodeId, info: &SurfaceInfo, origin: &Origin) -> Draft {
    let mut attrs = vec![
        (attr::URI, Value::from(info.uri.as_str())),
        (attr::MODE, Value::from(info.mode)),
        (attr::NAME, Value::from(info.name.as_str())),
        (attr::SERVER, Value::from(origin.server())),
        (attr::STATUS, Value::from(SurfaceStatus::Open.as_str())),
    ];
    if info.width > 0 && info.height > 0 {
        attrs.push((attr::WIDTH, Value::Int(i64::from(info.width))));
        attrs.push((attr::HEIGHT, Value::Int(i64::from(info.height))));
    }
    Draft::insert(parent, ElementKind::Surface, attrs, "")
}

pub fn closed(node: NodeId) -> Draft {
    Draft::set(node, attr::STATUS, SurfaceStatus::Closed.as_str())
}
