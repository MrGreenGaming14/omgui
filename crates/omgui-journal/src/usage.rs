use omgui_core_api::Node;
use serde::Serialize;

pub const USAGE_MODE: &str = "x-omgui-usage-mode";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum UsageMode {
    Step,
    Cumulative,
}

impl UsageMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Step => "step",
            Self::Cumulative => "cumulative",
        }
    }

    pub fn recorded(node: &Node) -> Option<Self> {
        match node.str_attr(USAGE_MODE)? {
            "step" => Some(Self::Step),
            "cumulative" => Some(Self::Cumulative),
            _ => None,
        }
    }
}
