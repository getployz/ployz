use std::collections::BTreeSet;

use super::{TOOLS, ToolId};

#[test]
fn a_tool_id_names_its_tool() {
    assert_eq!(ToolId::ALL.len(), TOOLS.len());
    for (id, entry) in ToolId::ALL.iter().zip(TOOLS) {
        assert_eq!(id.name(), entry.name, "{id:?} is not in catalog order");
    }
    let names = ToolId::ALL
        .iter()
        .map(|id| id.name())
        .collect::<BTreeSet<_>>();
    assert_eq!(names.len(), ToolId::ALL.len(), "two tools share a name");
}

#[test]
fn the_tool_def_binding_is_what_a_model_client_reads() {
    use ts_rs::TS;
    assert_eq!(
        super::ToolDef::decl(&ts_rs::Config::default()),
        "type ToolDef = { name: string, title: string, description: string, input_schema: JsonValue, output_schema: JsonValue, read_only: boolean, destructive: boolean, idempotent: boolean, open_world: boolean, gate: Gate, };"
    );
}
