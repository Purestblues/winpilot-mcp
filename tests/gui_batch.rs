#![cfg(windows)]

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{IsIconic, ShowWindow, SW_MINIMIZE};

struct OwnedProcess(Child);

impl Drop for OwnedProcess {
    fn drop(&mut self) {
        if self.0.try_wait().ok().flatten().is_none() {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

struct Client {
    _process: OwnedProcess,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    next_id: usize,
}

impl Client {
    fn new(profile: &std::path::Path) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_winpilot-mcp"))
            .env("WINPILOT_DISABLE_UPDATE_CHECK", "1")
            .env("USERPROFILE", profile)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let input = child.stdin.take().unwrap();
        let output = BufReader::new(child.stdout.take().unwrap());
        Self {
            _process: OwnedProcess(child),
            input,
            output,
            next_id: 0,
        }
    }

    fn call(&mut self, name: &str, arguments: Value) -> Value {
        self.next_id += 1;
        let request = json!({
            "jsonrpc":"2.0", "id":self.next_id, "method":"tools/call",
            "params":{"name":name,"arguments":arguments}
        });
        writeln!(self.input, "{request}").unwrap();
        self.input.flush().unwrap();
        let mut line = String::new();
        assert!(
            self.output.read_line(&mut line).unwrap() > 0,
            "server exited"
        );
        let reply: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(reply["id"], self.next_id);
        assert!(reply.get("error").is_none(), "{reply}");
        reply["result"].clone()
    }

    fn act(&mut self, handle: &str, actions: Value) -> (Value, Value) {
        let reply = self.call("gui_act", json!({"window_title":handle,"actions":actions}));
        let data = serde_json::from_str(reply["content"][0]["text"].as_str().unwrap()).unwrap();
        (reply, data)
    }
}

fn start_fixture() -> (OwnedProcess, String) {
    let mut fixture = OwnedProcess(
        Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-STA",
                "-Command",
                include_str!("gui_fixture.ps1"),
            ])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut output = BufReader::new(fixture.0.stdout.take().unwrap());
    let mut handle = String::new();
    output.read_line(&mut handle).unwrap();
    assert!(handle.trim().starts_with("0x"), "fixture failed: {handle}");
    (fixture, handle.trim().to_string())
}

fn summary(reply: &Value) -> Value {
    serde_json::from_str(reply["content"][0]["text"].as_str().unwrap()).unwrap()
}

fn image_bytes(reply: &Value, index: usize, mime: &str) -> Vec<u8> {
    let block = &reply["content"][index];
    assert_eq!(block["type"], "image");
    assert_eq!(block["mimeType"], mime);
    let mut bits = 0u32;
    let mut count = 0;
    let mut bytes = Vec::new();
    for ch in block["data"]
        .as_str()
        .unwrap()
        .bytes()
        .take_while(|ch| *ch != b'=')
    {
        let value = match ch {
            b'A'..=b'Z' => ch - b'A',
            b'a'..=b'z' => ch - b'a' + 26,
            b'0'..=b'9' => ch - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => panic!("invalid base64"),
        };
        bits = (bits << 6) | u32::from(value);
        count += 6;
        if count >= 8 {
            count -= 8;
            bytes.push((bits >> count) as u8);
        }
    }
    bytes
}

#[test]
#[ignore = "requires an unlocked interactive Windows desktop; moves the pointer to an owned test window"]
fn batch_execution_on_real_wpf_window() {
    let (_fixture, handle) = start_fixture();
    let handle = handle.as_str();
    let profile = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("target")
        .join(format!(
            "gui-regression-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis()
        ));
    std::fs::create_dir_all(&profile).unwrap();
    let mut client = Client::new(&profile);

    let inline = client.call(
        "gui_capture",
        json!({
            "window_title":handle,"delivery":"inline","max_edge":256
        }),
    );
    assert_eq!(inline["isError"], false, "{inline}");
    let data = summary(&inline);
    assert!(data.get("image_path").is_none());
    assert_eq!(data["image_content_index"], 1);
    let bytes = image_bytes(&inline, 1, "image/jpeg");
    let image = image::load_from_memory(&bytes).unwrap();
    assert_eq!(image.width().max(image.height()), 256);
    assert_eq!(data["width"], image.width());
    assert_eq!(data["height"], image.height());
    assert!(
        !profile.join(".gui_cache").exists(),
        "inline must not create files/directories"
    );

    for (name, mime) in [("both.png", "image/png"), ("both.jpg", "image/jpeg")] {
        let path = profile.join(name);
        let reply = client.call(
            "gui_capture",
            json!({
                "window_title":handle,"delivery":"both","max_edge":768,"save_path":path
            }),
        );
        assert_eq!(reply["isError"], false);
        let bytes = image_bytes(&reply, 1, mime);
        assert_eq!(bytes, std::fs::read(&path).unwrap());
        let image = image::load_from_memory(&bytes).unwrap();
        assert!(image.width().max(image.height()) <= 768);
        assert!(summary(&reply)["image_path"].is_string());
    }

    let reply = client.call("gui_act", json!({
        "window_title":handle,
        "actions":[
            {"type":"fill","target":{"id":"UserName"},"text":"Alex 测试"},
            {"type":"set_checked","target":{"id":"AutoStart"},"checked":true},
            {"type":"set_checked","target":{"id":"AutoStart"},"checked":true},
            {"type":"assert","target":{"id":"AutoStart"},"state":"checked"},
            {"type":"assert","target":{"id":"UserName"},"state":"text_contains","text":"Alex 测试"},
            {"type":"click","target":{"name":"Save","role":"Button"}},
            {"type":"wait_for","target":{"id":"Status"},"state":"text_contains","text":"Saved","timeout_ms":4000},
            {"type":"assert","target":{"id":"SaveCount"},"state":"text_contains","text":"Saves: 1"}
        ],
        "observe":{"tree":true,"screenshot":true,"budget":1000}
    }));
    assert_eq!(reply["isError"], false, "{reply}");
    let data: Value = serde_json::from_str(reply["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(data["executed"], 8);
    assert!(data["observation"]["tree"]
        .as_str()
        .unwrap()
        .contains("Saved"));
    let screenshot = data["observation"]["capture"]["image_path"]
        .as_str()
        .unwrap();
    assert!(std::path::Path::new(screenshot).is_file());
    eprintln!(
        "golden_path elapsed_ms={} screenshot={screenshot}",
        data["elapsed_ms"]
    );

    assert_eq!(reply["content"].as_array().unwrap().len(), 1);
    assert!(data["observation"]["capture"]
        .get("image_content_index")
        .is_none());

    let before_inline = std::fs::read_dir(profile.join(".gui_cache"))
        .unwrap()
        .count();
    for fail in [false, true] {
        let reply = client.call("gui_act", json!({
            "window_title":handle,
            "actions":[
                {"type":"capture","delivery":"inline","max_edge":256},
                {"type":"capture","delivery":"inline","max_edge":512},
                {"type":"assert","target":{"id":if fail { "Missing" } else { "SaveBtn" }},"state":"exists"}
            ],
            "observe":{"tree":false,"screenshot":true,"delivery":"inline","max_edge":768}
        }));
        assert_eq!(reply["isError"], fail);
        let data = summary(&reply);
        assert_eq!(data["captures"][0]["image_content_index"], 1);
        assert_eq!(data["captures"][1]["image_content_index"], 2);
        assert_eq!(data["observation"]["capture"]["image_content_index"], 3);
        assert_eq!(reply["content"].as_array().unwrap().len(), 4);
        for (index, edge) in [(1, 256), (2, 512), (3, 768)] {
            let image = image::load_from_memory(&image_bytes(&reply, index, "image/jpeg")).unwrap();
            assert!(image.width().max(image.height()) <= edge);
        }
        if fail {
            assert_eq!(data["executed"], 2);
            assert_eq!(data["failed_index"], 2);
        }
    }
    assert_eq!(
        std::fs::read_dir(profile.join(".gui_cache"))
            .unwrap()
            .count(),
        before_inline
    );

    for invalid in [
        json!({"type":"capture","delivery":"inline","save_as":"forbidden.png"}),
        json!({"type":"capture","delivery":"inline","save_path":"forbidden.png"}),
        json!({"type":"capture","max_edge":1025}),
    ] {
        let reply = client.call(
            "gui_act",
            json!({"window_title":handle,"actions":[
                {"type":"click","target":{"id":"SaveBtn"}}, invalid
            ]}),
        );
        assert_eq!(reply["isError"], true);
        assert!(reply["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("actions[1]"));
    }

    let (_, data) = client.act(
        handle,
        json!([
            {"type":"fill","target":{"id":"UserName"},"text":""},
            {"type":"set_checked","target":{"id":"AutoStart"},"checked":false},
            {"type":"assert","target":{"id":"AutoStart"},"state":"unchecked"},
            {"type":"wait_for","target":{"id":"NeverCreated"},"state":"gone"},
            {"type":"wait_for","target":{"id":"HiddenStatus"},"state":"hidden"},
            {"type":"wait_for","target":{"id":"SaveBtn"},"state":"enabled"}
        ]),
    );
    assert_eq!(data["status"], "ok", "{data}");

    for (action, code) in [
        (
            json!({"type":"click","target":{"name":"Duplicate","role":"Button"}}),
            "ELEMENT_AMBIGUOUS",
        ),
        (
            json!({"type":"click","target":{"id":"DisabledBtn"}}),
            "ELEMENT_DISABLED",
        ),
        (
            json!({"type":"fill","target":{"id":"ReadOnlyInput"},"text":"x"}),
            "ELEMENT_READ_ONLY",
        ),
        (
            json!({"type":"fill","target":{"id":"SaveBtn"},"text":"x"}),
            "UNSUPPORTED_PATTERN",
        ),
        (
            json!({"type":"fill","target":{"id":"Secret"},"text":"x"}),
            "PROTECTED_VALUE",
        ),
        (
            json!({"type":"assert","target":{"id":"AutoStart"},"state":"checked"}),
            "ASSERT_FAILED",
        ),
        (
            json!({"type":"wait_for","target":{"id":"NeverCreated"},"state":"visible","timeout_ms":100}),
            "WAIT_TIMEOUT",
        ),
    ] {
        let (reply, data) = client.act(
            handle,
            json!([
                {"type":"assert","target":{"id":"SaveBtn"},"state":"exists"},
                action,
                {"type":"click","target":{"id":"SaveBtn"}}
            ]),
        );
        assert_eq!(reply["isError"], true, "{data}");
        assert_eq!(data["status"], "partial");
        assert_eq!(data["executed"], 1);
        assert_eq!(data["failed_index"], 1);
        assert_eq!(data["error"]["code"], code, "{data}");
        assert!(data["observation"]["tree"].is_string());
        assert!(data["recovery"].as_str().unwrap().contains("never replay"));
        if code == "ELEMENT_AMBIGUOUS" {
            assert_eq!(data["error"]["candidates"].as_array().unwrap().len(), 2);
        }
    }

    let invalid = client.call(
        "gui_act",
        json!({
            "window_title":handle,
            "actions":[
                {"type":"click","target":{"id":"SaveBtn"}},
                {"type":"wait_for","target":{"id":"Status"},"state":"text_contains"}
            ]
        }),
    );
    assert_eq!(invalid["isError"], true);
    assert!(invalid["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("actions[1]"));

    let timeout = client.call("gui_act", json!({
        "window_title":handle,"timeout_ms":500,
        "actions":[{"type":"wait_for","target":{"id":"NeverCreated"},"state":"exists","timeout_ms":3000}]
    }));
    let timed_out: Value =
        serde_json::from_str(timeout["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(timed_out["error"]["code"], "BATCH_TIMEOUT");

    let (reply, data) = client.act(
        handle,
        json!([
            {"type":"assert","target":{"id":"SaveCount"},"state":"text_contains","text":"Saves: 1"},
            {"type":"hover","element_path":"/SaveBtn"},
            {"type":"click","element_path":"/UserName"},
            {"type":"type","text":"legacy"},
            {"type":"hotkey","keys":["ctrl","a"]},
            {"type":"wait","ms":30},
            {"type":"assert","target":{"id":"UserName"},"state":"text_contains","text":"legacy"}
        ]),
    );
    assert_eq!(reply["isError"], false, "{data}");
    let recording = client.call("gui_act", json!({
        "window_title":handle,
        "record":{"output_mode":"filmstrip","backend":"gdi","quality":"low","pre_roll_ms":30,"post_roll_ms":50},
        "actions":[{"type":"hover","target":{"id":"SaveBtn"}},{"type":"wait","ms":200}]
    }));
    assert_eq!(recording["isError"], false, "{recording}");
    let recording: Value =
        serde_json::from_str(recording["content"][0]["text"].as_str().unwrap()).unwrap();
    assert!(
        recording["recording"]["filmstrip_path"].is_string(),
        "{recording}"
    );

    let (reply, data) = client.act(handle, json!([
        {"type":"hover","element_path":"savebtn"},
        {"type":"hover","element_path":"/savebtn"},
        {"type":"fill","target":{"id":"DynamicInput"},"text":"old element"},
        {"type":"click","target":{"id":"ReplaceBtn"}},
        {"type":"wait_for","target":{"id":"DynamicInput"},"state":"text_contains","text":"Replacement"},
        {"type":"fill","target":{"id":"DynamicInput"},"text":"new element"},
        {"type":"assert","target":{"id":"DynamicInput"},"state":"text_contains","text":"new element"},
        {"type":"click","target":{"id":"AddDuplicateBtn"}},
        {"type":"fill","target":{"id":"DynamicInput"},"text":"must not guess"}
    ]));
    assert_eq!(reply["isError"], true, "{data}");
    assert_eq!(data["executed"], 8, "{data}");
    assert_eq!(data["error"]["code"], "ELEMENT_AMBIGUOUS");

    let mut focus_times = Vec::new();
    for _ in 0..7 {
        let (reply, data) = client.act(handle, json!([{"type":"wait","ms":0}]));
        assert_eq!(reply["isError"], false);
        focus_times.push(data["elapsed_ms"].as_u64().unwrap());
    }
    focus_times.sort();
    eprintln!(
        "already_focused median_ms={} samples={focus_times:?}",
        focus_times[3]
    );

    let hwnd = HWND(usize::from_str_radix(handle.trim_start_matches("0x"), 16).unwrap() as *mut _);
    unsafe {
        let _ = ShowWindow(hwnd, SW_MINIMIZE);
        assert!(IsIconic(hwnd).as_bool());
    }
    let (reply, data) = client.act(
        handle,
        json!([
            {"type":"click","target":{"id":"UserName"}},
            {"type":"hotkey","keys":["ctrl","a"]},
            {"type":"type","text":"restored","type_mode":"keys"}
        ]),
    );
    assert_eq!(reply["isError"], false, "{data}");
    assert!(!unsafe { IsIconic(hwnd).as_bool() });
    let record = client.call(
        "gui_record",
        json!({
            "window_title":handle,"auto_focus":true,"duration_ms":200,
            "output_mode":"filmstrip","backend":"gdi","quality":"low"
        }),
    );
    assert_eq!(record["isError"], false, "{record}");

    let (_second_fixture, second_handle) = start_fixture();
    let (reply, data) = client.act(
        &second_handle,
        json!([
            {"type":"click","target":{"id":"UserName"}}
        ]),
    );
    assert_eq!(reply["isError"], false, "{data}");
    for action in [
        json!({"type":"type","text":"wrong window","type_mode":"keys"}),
        json!({"type":"hotkey","keys":["ctrl","a"]}),
    ] {
        let reply = client.call(
            "gui_act",
            json!({
                "window_title":handle,"auto_focus":false,"actions":[action]
            }),
        );
        let data = summary(&reply);
        assert_eq!(reply["isError"], true);
        assert_eq!(data["executed"], 0);
        assert_eq!(data["error"]["code"], "FOCUS_LOST", "{data}");
    }
    let (reply, data) = client.act(
        &second_handle,
        json!([
            {"type":"assert","target":{"id":"UserName"},"state":"text_contains","text":"Before"}
        ]),
    );
    assert_eq!(reply["isError"], false, "{data}");
    assert_eq!(
        client.call("gui_close_window", json!({"window_title":second_handle}))["isError"],
        false
    );

    let closed = client.call("gui_close_window", json!({"window_title":handle}));
    assert_eq!(closed["isError"], false, "{closed}");
}
