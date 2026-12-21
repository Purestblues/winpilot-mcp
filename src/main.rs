#![recursion_limit = "256"]

mod capability;
mod mcp;
mod probe_video;
mod tools;
mod updater;
mod win32;

use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tracing::{debug, error, warn};

use crate::mcp::protocol::{JsonRpcRequest, JsonRpcResponse};
use crate::mcp::router::handle_request;
use crate::win32::capture::capture_window;
use crate::win32::uia::inspect_window;
use crate::win32::window::{init_dpi_awareness, list_windows};

fn print_help() {
    println!(
        "winpilot-mcp {} - Zero-dependency Windows GUI control & visual debug MCP server\n\
         \n\
         USAGE:\n\
           winpilot-mcp [OPTIONS]\n\
         \n\
         OPTIONS:\n\
           (no args)         Start MCP JSON-RPC 2.0 server over stdio\n\
           -h, --help        Print this help message and exit\n\
           -V, --version     Print version information and exit\n\
           --list-windows    List visible desktop windows as JSON and exit\n\
           --selftest        Run native Win32 enumeration, UIA, and capture self-test\n\
           --check-update    Check GitHub Releases (stable) for a newer version\n\
           --self-update     Download latest release zip and hot-swap executable",
        env!("CARGO_PKG_VERSION")
    );
}

fn run_selftest() -> anyhow::Result<()> {
    let windows = list_windows(None, false)?;
    if let Some(first) = windows.first() {
        let tree = inspect_window(&first.handle, 2, 400, None, false, false).ok();
        let cap = capture_window(
            &first.handle,
            None,
            None,
            crate::win32::capture::CaptureDelivery::File,
            crate::win32::capture::default_max_edge(),
        )
        .ok();
        let summary = serde_json::json!({
            "status": "ok",
            "version": env!("CARGO_PKG_VERSION"),
            "windows_found": windows.len(),
            "sample_window": {
                "handle": first.handle,
                "title": first.title,
                "rect": first.rect
            },
            "uia_ok": tree.is_some(),
            "capture": cap
        });
        println!("{}", serde_json::to_string_pretty(&summary)?);
    } else {
        let summary = serde_json::json!({
            "status": "ok",
            "version": env!("CARGO_PKG_VERSION"),
            "windows_found": 0,
            "note": "No visible top-level windows to sample"
        });
        println!("{}", serde_json::to_string_pretty(&summary)?);
    }
    Ok(())
}

fn handle_cli_args() -> Option<i32> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        return None;
    }

    match args.as_slice() {
        [flag] if flag == "--version" || flag == "-V" => {
            println!("winpilot-mcp {}", env!("CARGO_PKG_VERSION"));
            Some(0)
        }
        [flag] if flag == "--help" || flag == "-h" => {
            print_help();
            Some(0)
        }
        [flag] if flag == "--list-windows" => match list_windows(None, false) {
            Ok(wins) => {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&wins).unwrap_or_else(|_| "[]".to_string())
                );
                Some(0)
            }
            Err(e) => {
                eprintln!("Error listing windows: {e}");
                Some(1)
            }
        },
        [flag] if flag == "--selftest" => match run_selftest() {
            Ok(()) => Some(0),
            Err(e) => {
                eprintln!("Self-test failed: {e}");
                Some(1)
            }
        },
        [flag] if flag == "--check-update" => match crate::updater::check_for_updates(true, 8000) {
            Ok(res) => {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&res).unwrap_or_else(|_| "{}".to_string())
                );
                Some(0)
            }
            Err(e) => {
                eprintln!("Update check failed: {e}");
                Some(1)
            }
        },
        [flag] if flag == "--self-update" => {
            match crate::updater::check_for_updates(true, 10_000) {
                Ok(info) if info.update_available => {
                    match crate::updater::download_and_apply_update(&info, 45_000) {
                        Ok(applied) => {
                            println!(
                                "{}",
                                serde_json::to_string_pretty(&applied)
                                    .unwrap_or_else(|_| "{}".to_string())
                            );
                            Some(0)
                        }
                        Err(e) => {
                            eprintln!("Self-update failed: {e}");
                            Some(1)
                        }
                    }
                }
                Ok(info) => {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&info).unwrap_or_else(|_| "{}".to_string())
                    );
                    Some(0)
                }
                Err(e) => {
                    eprintln!("Update check failed: {e}");
                    Some(1)
                }
            }
        }
        [flag, out_path] if flag == "--generate-probe-asset" => {
            match crate::probe_video::generate_probe_asset(std::path::Path::new(out_path)) {
                Ok(p) => {
                    println!("Generated probe asset: {p}");
                    Some(0)
                }
                Err(e) => {
                    eprintln!("Failed to generate probe asset: {e}");
                    Some(1)
                }
            }
        }
        _ => {
            eprintln!("Unknown arguments: {}", args.join(" "));
            eprintln!("Run 'winpilot-mcp --help' for usage.");
            Some(2)
        }
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    init_dpi_awareness();

    if let Some(exit_code) = handle_cli_args() {
        std::process::exit(exit_code);
    }

    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_max_level(tracing::Level::WARN)
        .init();

    debug!("winpilot-mcp started on stdio");

    let stdin = tokio::io::stdin();
    let mut stdout = tokio::io::stdout();
    let mut lines = BufReader::new(stdin).lines();

    while let Some(line) = lines.next_line().await? {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        let response = match serde_json::from_str::<JsonRpcRequest>(trimmed) {
            Ok(req) => handle_request(req).await,
            Err(e) => {
                warn!("Invalid JSON-RPC message: {e}");
                Some(JsonRpcResponse::err(
                    Value::Null,
                    -32700,
                    format!("Parse error: {e}"),
                ))
            }
        };

        if let Some(resp) = response {
            let json = match serde_json::to_string(&resp) {
                Ok(s) => s,
                Err(e) => {
                    error!("Failed to serialize response: {e}");
                    continue;
                }
            };
            stdout.write_all(json.as_bytes()).await?;
            stdout.write_all(b"\n").await?;
            stdout.flush().await?;
        }
    }

    Ok(())
}
