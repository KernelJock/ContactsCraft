use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

fn make_temp_dir(label: &str) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "contactscraft_cli_it_{label}_{}_{nanos}",
        std::process::id()
    ));
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

fn fixture_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(name)
}

#[test]
fn cli_health_import_list_and_export() -> Result<(), Box<dyn std::error::Error>> {
    let bin = env!("CARGO_BIN_EXE_contactscraft-cli");
    let dir = make_temp_dir("cli")?;
    let db = dir.join("hub.db");
    let backups = dir.join("backups");

    let health = Command::new(bin)
        .args(["--db"])
        .arg(&db)
        .args(["--backup-dir"])
        .arg(&backups)
        .arg("health")
        .output()?;
    assert!(health.status.success());
    let json_health: Value = serde_json::from_slice(&health.stdout)?;
    assert_eq!(
        json_health.get("type").and_then(Value::as_str),
        Some("health")
    );

    let imp = Command::new(bin)
        .args(["--db"])
        .arg(&db)
        .args(["--backup-dir"])
        .arg(&backups)
        .arg("import")
        .arg(fixture_path("sample_linkedin_connections.csv"))
        .output()?;
    assert!(imp.status.success());
    let json_imp: Value = serde_json::from_slice(&imp.stdout)?;
    assert_eq!(json_imp.get("imported").and_then(Value::as_u64), Some(3));

    let out_csv = dir.join("exported.csv");
    let exp = Command::new(bin)
        .args(["--db"])
        .arg(&db)
        .args(["--backup-dir"])
        .arg(&backups)
        .arg("export")
        .arg(&out_csv)
        .args(["--format", "csv"])
        .output()?;
    assert!(exp.status.success());
    assert!(out_csv.is_file());

    fs::remove_dir_all(&dir)?;
    Ok(())
}

#[test]
fn mcp_refuses_to_start_without_both_roots() -> Result<(), Box<dyn std::error::Error>> {
    let bin = env!("CARGO_BIN_EXE_contactscraft-cli");
    let read_dir = make_temp_dir("read_only")?;

    let no_args = Command::new(bin).arg("mcp").output()?;
    assert!(!no_args.status.success());

    let missing_write = Command::new(bin)
        .args(["mcp", "--automation-read-root"])
        .arg(&read_dir)
        .output()?;
    assert!(!missing_write.status.success());

    fs::remove_dir_all(&read_dir)?;
    Ok(())
}

fn assert_mcp_tool_metadata(tools: &Value) -> Result<(), Box<dyn std::error::Error>> {
    let tool_arr = tools
        .pointer("/result/tools")
        .and_then(Value::as_array)
        .ok_or("missing tools array")?;
    assert_eq!(tool_arr.len(), 41);
    assert!(tool_arr.iter().any(|t| {
        t.get("name").and_then(Value::as_str) == Some("get_enrichment_context")
            && t.pointer("/annotations/readOnlyHint")
                .and_then(Value::as_bool)
                == Some(true)
    }));
    for tool in tool_arr {
        assert!(
            tool.pointer("/annotations/readOnlyHint")
                .and_then(Value::as_bool)
                .is_some(),
            "missing readOnlyHint annotation on tool: {tool}"
        );
        assert!(
            tool.pointer("/annotations/destructiveHint")
                .and_then(Value::as_bool)
                .is_some(),
            "missing destructiveHint annotation on tool: {tool}"
        );
    }
    let find_tool = |name: &str| {
        tool_arr
            .iter()
            .find(|t| t.get("name").and_then(Value::as_str) == Some(name))
    };
    assert_eq!(
        find_tool("list_contacts")
            .and_then(|t| t.pointer("/annotations/readOnlyHint"))
            .and_then(Value::as_bool),
        Some(true)
    );
    assert_eq!(
        find_tool("delete_contact")
            .and_then(|t| t.pointer("/annotations/destructiveHint"))
            .and_then(Value::as_bool),
        Some(true)
    );
    for expected in [
        "patch_contact",
        "list_conflicts",
        "resolve_conflict",
        "resync_contact",
    ] {
        assert!(find_tool(expected).is_some(), "missing tool {expected}");
    }
    assert_eq!(
        find_tool("export_file")
            .and_then(|t| t.pointer("/inputSchema/properties/format/enum"))
            .and_then(Value::as_array)
            .map(Vec::len),
        Some(5)
    );
    Ok(())
}

#[test]
fn mcp_stdio_initialize_tools_and_sandbox_enforcement() -> Result<(), Box<dyn std::error::Error>> {
    let bin = env!("CARGO_BIN_EXE_contactscraft-cli");
    let base = make_temp_dir("mcp_stdio")?;
    let read_dir = base.join("read");
    let write_dir = base.join("write");
    fs::create_dir_all(&read_dir)?;
    fs::create_dir_all(&write_dir)?;
    let sample_csv = read_dir.join("linkedin.csv");
    fs::copy(fixture_path("sample_linkedin_connections.csv"), &sample_csv)?;
    let outside_secret = base.join("outside.csv");
    fs::write(&outside_secret, "First Name,Last Name\nNo,Read\n")?;

    let mut child = Command::new(bin)
        .args(["--db"])
        .arg(base.join("hub.db"))
        .args(["--backup-dir"])
        .arg(base.join("backups"))
        .args(["mcp", "--automation-read-root"])
        .arg(&read_dir)
        .args(["--automation-write-root"])
        .arg(&write_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;

    let mut stdin = child.stdin.take().ok_or("failed capturing mcp stdin")?;
    let stdout = child.stdout.take().ok_or("failed capturing mcp stdout")?;
    let mut reader = BufReader::new(stdout);

    let send = |stdin: &mut std::process::ChildStdin,
                reader: &mut BufReader<std::process::ChildStdout>,
                msg: Value|
     -> Result<Value, Box<dyn std::error::Error>> {
        let mut line = serde_json::to_vec(&msg)?;
        line.push(b'\n');
        stdin.write_all(&line)?;
        stdin.flush()?;
        let mut resp = String::new();
        reader.read_line(&mut resp)?;
        Ok(serde_json::from_str(&resp)?)
    };

    let init = send(
        &mut stdin,
        &mut reader,
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}}),
    )?;
    assert_eq!(
        init.pointer("/result/serverInfo/name")
            .and_then(Value::as_str),
        Some("contactscraft-cli")
    );

    let tools = send(
        &mut stdin,
        &mut reader,
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
    )?;
    assert_mcp_tool_metadata(&tools)?;

    // Non-object JSON-RPC payload returns -32600 Invalid Request.
    let bad_env = send(&mut stdin, &mut reader, json!([1, 2, 3]))?;
    assert_eq!(
        bad_env.pointer("/error/code").and_then(Value::as_i64),
        Some(-32600)
    );

    // Empty email/phone strings are ignored on create_contact.
    let created = send(
        &mut stdin,
        &mut reader,
        json!({
            "jsonrpc": "2.0",
            "id": 20,
            "method": "tools/call",
            "params": {
                "name": "create_contact",
                "arguments": { "first_name": "Clean", "email": "   ", "phone": "" }
            }
        }),
    )?;
    let text = created
        .pointer("/result/content/0/text")
        .and_then(Value::as_str)
        .ok_or("missing created text")?;
    let contact_val: Value = serde_json::from_str(text)?;
    assert!(
        contact_val
            .get("emails")
            .and_then(Value::as_array)
            .is_some_and(Vec::is_empty)
    );
    assert!(
        contact_val
            .get("phones")
            .and_then(Value::as_array)
            .is_some_and(Vec::is_empty)
    );

    // patch_contact updates partial fields while preserving existing values.
    let contact_id = contact_val
        .get("id")
        .and_then(Value::as_str)
        .ok_or("missing created contact id")?;
    let patched = send(
        &mut stdin,
        &mut reader,
        json!({
            "jsonrpc": "2.0",
            "id": 21,
            "method": "tools/call",
            "params": {
                "name": "patch_contact",
                "arguments": {
                    "id": contact_id,
                    "company": "Acme Labs",
                    "pinned": true,
                    "add_email": "clean@acme.example"
                }
            }
        }),
    )?;
    assert_eq!(
        patched.pointer("/result/isError").and_then(Value::as_bool),
        Some(false)
    );
    let patched_text = patched
        .pointer("/result/content/0/text")
        .and_then(Value::as_str)
        .ok_or("missing patched text")?;
    let patched_val: Value = serde_json::from_str(patched_text)?;
    assert_eq!(
        patched_val.get("first_name").and_then(Value::as_str),
        Some("Clean")
    );
    assert_eq!(
        patched_val.get("company").and_then(Value::as_str),
        Some("Acme Labs")
    );
    assert_eq!(
        patched_val.get("pinned").and_then(Value::as_bool),
        Some(true)
    );
    assert_eq!(
        patched_val
            .get("emails")
            .and_then(Value::as_array)
            .map(Vec::len),
        Some(1)
    );

    // list_conflicts succeeds with an empty conflicts list.
    let conflicts = send(
        &mut stdin,
        &mut reader,
        json!({
            "jsonrpc": "2.0",
            "id": 22,
            "method": "tools/call",
            "params": { "name": "list_conflicts", "arguments": {} }
        }),
    )?;
    assert_eq!(
        conflicts
            .pointer("/result/isError")
            .and_then(Value::as_bool),
        Some(false)
    );

    // Import inside read root succeeds.
    let imp_ok = send(
        &mut stdin,
        &mut reader,
        json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": { "name": "import_file", "arguments": { "path": sample_csv } }
        }),
    )?;
    assert_eq!(
        imp_ok.pointer("/result/isError").and_then(Value::as_bool),
        Some(false)
    );

    // Import outside read root is rejected cleanly with isError: true.
    let imp_bad = send(
        &mut stdin,
        &mut reader,
        json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": { "name": "import_file", "arguments": { "path": outside_secret } }
        }),
    )?;
    assert_eq!(
        imp_bad.pointer("/result/isError").and_then(Value::as_bool),
        Some(true)
    );

    // Export inside write root succeeds; outside write root fails.
    let exp_ok = send(
        &mut stdin,
        &mut reader,
        json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": { "name": "export_file", "arguments": { "path": write_dir.join("out.vcf"), "format": "vcf" } }
        }),
    )?;
    assert_eq!(
        exp_ok.pointer("/result/isError").and_then(Value::as_bool),
        Some(false)
    );

    let exp_bad = send(
        &mut stdin,
        &mut reader,
        json!({
            "jsonrpc": "2.0",
            "id": 6,
            "method": "tools/call",
            "params": { "name": "export_file", "arguments": { "path": base.join("escape.vcf"), "format": "vcf" } }
        }),
    )?;
    assert_eq!(
        exp_bad.pointer("/result/isError").and_then(Value::as_bool),
        Some(true)
    );

    // Export .ics calendar format inside write root succeeds.
    let exp_ics = send(
        &mut stdin,
        &mut reader,
        json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "tools/call",
            "params": {
                "name": "export_file",
                "arguments": { "path": write_dir.join("dates.ics"), "format": "ics" }
            }
        }),
    )?;
    assert_eq!(
        exp_ics.pointer("/result/isError").and_then(Value::as_bool),
        Some(false)
    );
    assert!(write_dir.join("dates.ics").is_file());

    drop(stdin);
    let status = child.wait()?;
    assert!(status.success());
    fs::remove_dir_all(&base)?;
    Ok(())
}

#[test]
fn mcp_http_rejects_non_loopback_and_serves_loopback_requests()
-> Result<(), Box<dyn std::error::Error>> {
    use std::io::Read as _;
    use std::net::{TcpListener, TcpStream};
    use std::time::Duration;

    let base = make_temp_dir("mcp-http")?;
    let read_dir = base.join("read");
    let write_dir = base.join("write");
    fs::create_dir_all(&read_dir)?;
    fs::create_dir_all(&write_dir)?;
    let db = base.join("hub.db");
    let backups = base.join("backups");

    // Non-loopback bind must be rejected.
    let bad_bind = Command::new(env!("CARGO_BIN_EXE_contactscraft-cli"))
        .args([
            "--db",
            db.to_str().ok_or("bad db path")?,
            "--backup-dir",
            backups.to_str().ok_or("bad backups path")?,
            "mcp",
            "--automation-read-root",
            read_dir.to_str().ok_or("bad read dir")?,
            "--automation-write-root",
            write_dir.to_str().ok_or("bad write dir")?,
            "--http-bind",
            "0.0.0.0:8787",
        ])
        .output()?;
    assert!(!bad_bind.status.success());
    assert!(
        String::from_utf8_lossy(&bad_bind.stderr).contains("non-loopback"),
        "expected non-loopback rejection message"
    );

    // Pick an ephemeral free loopback port.
    let port = {
        let probe = TcpListener::bind("127.0.0.1:0")?;
        probe.local_addr()?.port()
    };
    let bind_addr = format!("127.0.0.1:{port}");
    let mut child = Command::new(env!("CARGO_BIN_EXE_contactscraft-cli"))
        .args([
            "--db",
            db.to_str().ok_or("bad db path")?,
            "--backup-dir",
            backups.to_str().ok_or("bad backups path")?,
            "mcp",
            "--automation-read-root",
            read_dir.to_str().ok_or("bad read dir")?,
            "--automation-write-root",
            write_dir.to_str().ok_or("bad write dir")?,
            "--http-bind",
            &bind_addr,
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;

    let post_mcp = |payload: &Value| -> Result<String, Box<dyn std::error::Error>> {
        let body = serde_json::to_vec(payload)?;
        let mut last_err = None;
        for _ in 0..40 {
            match TcpStream::connect(&bind_addr) {
                Ok(mut stream) => {
                    stream.set_read_timeout(Some(Duration::from_secs(3)))?;
                    let req = format!(
                        "POST /mcp HTTP/1.1\r\nHost: {bind_addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    stream.write_all(req.as_bytes())?;
                    stream.write_all(&body)?;
                    let mut resp = String::new();
                    stream.read_to_string(&mut resp)?;
                    return Ok(resp);
                }
                Err(e) => {
                    last_err = Some(e);
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        }
        Err(format!("failed connecting to MCP HTTP server: {last_err:?}").into())
    };

    let res = (|| -> Result<(), Box<dyn std::error::Error>> {
        let init_resp = post_mcp(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {}
        }))?;
        assert!(init_resp.starts_with("HTTP/1.1 200 OK"));
        assert!(init_resp.contains("contactscraft-cli"));

        let list_resp = post_mcp(&json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/list"
        }))?;
        assert!(list_resp.starts_with("HTTP/1.1 200 OK"));
        assert!(list_resp.contains("get_enrichment_context"));

        let created_resp = post_mcp(&json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "create_contact",
                "arguments": {
                    "first_name": "Ada",
                    "last_name": "Lovelace",
                    "email": "ada@acme.example"
                }
            }
        }))?;
        let (_, body) = created_resp
            .split_once("\r\n\r\n")
            .ok_or("missing HTTP body separator")?;
        let created_json: Value = serde_json::from_str(body)?;
        let text = created_json
            .pointer("/result/content/0/text")
            .and_then(Value::as_str)
            .ok_or("missing contact text")?;
        let contact_val: Value = serde_json::from_str(text)?;
        let cid = contact_val
            .get("id")
            .and_then(Value::as_str)
            .ok_or("missing created contact id")?;

        let ctx_resp = post_mcp(&json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": "get_enrichment_context",
                "arguments": { "contact_id": cid }
            }
        }))?;
        assert!(ctx_resp.starts_with("HTTP/1.1 200 OK"));
        assert!(ctx_resp.contains("acme.example"));

        // Reject cross-origin browser CSRF, text/plain simple requests, and DNS-rebinding Host headers.
        let send_raw = |raw: &str| -> Result<String, Box<dyn std::error::Error>> {
            let mut stream = TcpStream::connect(&bind_addr)?;
            stream.set_read_timeout(Some(Duration::from_secs(3)))?;
            stream.write_all(raw.as_bytes())?;
            let mut resp = String::new();
            stream.read_to_string(&mut resp)?;
            Ok(resp)
        };
        let payload = r#"{"jsonrpc":"2.0","id":9,"method":"ping"}"#;
        let bad_origin = format!(
            "POST /mcp HTTP/1.1\r\nHost: {bind_addr}\r\nOrigin: https://evil.example\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
            payload.len()
        );
        assert!(send_raw(&bad_origin)?.starts_with("HTTP/1.1 403"));
        let bad_host = format!(
            "POST /mcp HTTP/1.1\r\nHost: evil.example\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
            payload.len()
        );
        assert!(send_raw(&bad_host)?.starts_with("HTTP/1.1 403"));
        let bad_ct = format!(
            "POST /mcp HTTP/1.1\r\nHost: {bind_addr}\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
            payload.len()
        );
        assert!(send_raw(&bad_ct)?.starts_with("HTTP/1.1 415"));
        Ok(())
    })();

    let _ = child.kill();
    let _ = child.wait();
    let _ = fs::remove_dir_all(&base);
    res
}
