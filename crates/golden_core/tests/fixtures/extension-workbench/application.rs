use golden_engine::{
    app::ProjectLifecycle,
    extensions::ExtensionNode,
    node::{Node, NodeData, UserContainerRules},
};

pub struct Tools(NodeData);

impl Tools {
    pub const NODE_TYPE: &str = "fixture.extension_tools";

    fn new() -> Self {
        Self(NodeData::new("Extension Tools".into()))
    }
}

impl Node for Tools {
    fn get_type(&self) -> &str {
        Self::NODE_TYPE
    }

    fn node_data(&self) -> &NodeData {
        &self.0
    }

    fn node_data_mut(&mut self) -> &mut NodeData {
        &mut self.0
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn user_container_rules(&self) -> Option<UserContainerRules> {
        Some(UserContainerRules::new(&[ExtensionNode::NODE_TYPE]))
    }

    fn project_create(node_type: &str) -> Option<Self> {
        (node_type == Self::NODE_TYPE).then(Self::new)
    }
}

golden_engine::define_node_enum!(
    pub enum ToolApp {
        Tools,
        ExtensionNode,
    }
);

impl ProjectLifecycle for ToolApp {
    fn application_id() -> &'static str {
        "golden.extension-workbench-fixture"
    }

    fn app_data_directory_name() -> &'static str {
        "Golden Extension Workbench Fixture"
    }

    fn create_project_root() -> Self {
        Tools::new().into()
    }

    fn extension_capabilities() -> Option<golden_extensions::HostCapabilities> {
        Some(Default::default())
    }
}
