#![allow(unused)]
use domain::ProjectId;
use mcp_adapter::client::AgentClient;
use mcp_adapter::server::McpStdioServer;
use std::io::Cursor;

#[test]
fn test_stdout_purity_across_all_failure_modes() {
    // 1. Point client to an unreachable / non-existent daemon endpoint
    let client = AgentClient::new(
        r"\\.\pipe\porygon_unreachable_endpoint_test_999",
        "test-operator",
        ProjectId::new_v7(),
        None,
    );

    let mut server = McpStdioServer::new(client);

    // Sequence of inputs testing:
    // a. Malformed JSON
    // b. Unregistered method
    // c. Tool call when daemon is completely unreachable
    // d. Tool call to forbidden tool (shell)
    // e. Empty line
    let input = concat!(
        "NOT_A_JSON_STRING\n",
        "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"unknown_method\"}\n",
        "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/call\",\"params\":{\"name\":\"read_file\",\"arguments\":{\"path\":\"foo.txt\"}}}\n",
        "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tools/call\",\"params\":{\"name\":\"shell\",\"arguments\":{\"cmd\":\"ls\"}}}\n",
        "\n",
        "{\"jsonrpc\":\"2.0\",\"id\":4,\"method\":\"ping\"}\n"
    );

    let reader = Cursor::new(input.as_bytes());
    let mut writer = Vec::new();

    let res = server.run_stdio(reader, &mut writer);
    assert!(res.is_ok());

    let stdout_bytes = writer;
    let stdout_str = String::from_utf8(stdout_bytes).expect("stdout must be valid UTF-8");

    // Acceptance criterion 2:
    // Zero non-JSON bytes appear on stdout across any failure mode (e.g. daemon unreachable, serialization errors).
    // Every single line emitted to stdout MUST be a valid JSON-RPC message.
    let lines: Vec<&str> = stdout_str
        .lines()
        .filter(|l| !l.trim().is_empty())
        .collect();
    assert_eq!(lines.len(), 5); // 5 responses expected for the 5 valid or malformed queries

    for (idx, line) in lines.iter().enumerate() {
        let parsed: Result<serde_json::Value, _> = serde_json::from_str(line);
        assert!(
            parsed.is_ok(),
            "Line {idx} on stdout is NOT valid JSON: {line}"
        );
        let val = parsed.unwrap();
        assert_eq!(val["jsonrpc"], "2.0", "Line {idx} must be JSON-RPC 2.0");
    }

    // Specific assertions on responses:
    // 1. Parse error for malformed input
    let p1: serde_json::Value = serde_json::from_str(lines[0]).unwrap();
    assert_eq!(p1["error"]["code"], -32700);

    // 2. Method not found
    let p2: serde_json::Value = serde_json::from_str(lines[1]).unwrap();
    assert_eq!(p2["id"], 1);
    assert_eq!(p2["error"]["code"], -32601);

    // 3. Unreachable daemon tool call returned tool execution error in MCP content, NOT raw log
    let p3: serde_json::Value = serde_json::from_str(lines[2]).unwrap();
    assert_eq!(p3["id"], 2);
    assert_eq!(p3["result"]["isError"], true);
    assert!(
        p3["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("Error executing read_file")
    );

    // 4. Forbidden tool (shell) rejected with error
    let p4: serde_json::Value = serde_json::from_str(lines[3]).unwrap();
    assert_eq!(p4["id"], 3);
    assert_eq!(p4["error"]["code"], -32601);
    assert!(
        p4["error"]["message"]
            .as_str()
            .unwrap()
            .contains("not found or capability not permitted")
    );

    // 5. Ping success
    let p5: serde_json::Value = serde_json::from_str(lines[4]).unwrap();
    assert_eq!(p5["id"], 4);
    assert!(p5["result"].is_object());
}
