use clevis_build::{build_plugin, list_backends, BuildRequest};
use clevis_codegen::{
    generate_rust, generate_sdk, verify_sdk_dir, write_sdk, IdlIr, SUPPORTED_LANGUAGES,
    SUPPORTED_MODES, SUPPORTED_TRANSPORTS,
};
use clevis_manifest::Manifest;
use clevis_rpc::{
    decode_response, encode_control, encode_request, ControlEnvelope, RpcRequest, RpcResponse,
    CONTROL_PROTOCOL_VERSION, RPC_VERSION,
};
use clevis_trust::{hex_encode, PublicKey, SecretKey};
use serde_json::json;
use std::env;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

mod tui;

static TOKEN_OVERRIDE: OnceLock<String> = OnceLock::new();
const MAX_FRAME_BYTES: u64 = 16 * 1024 * 1024;

fn main() {
    let _ = clevis_platform::console::enable_utf8_console();
    if let Err(err) = run() {
        eprintln!("error: {err}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    let args = extract_global_token(raw_args)?;
    if args.is_empty() || args[0] == "--help" || args[0] == "-h" {
        print_help();
        return Ok(());
    }

    match args[0].as_str() {
        "rpc" => rpc(&args[1..]),
        "idl" => idl(&args[1..]),
        "sdk" => sdk(&args[1..]),
        "grant" => permission_command(&args[1..], "grant"),
        "revoke" => permission_command(&args[1..], "revoke"),
        "scope" => scope_command(&args[1..]),
        "plugin" => plugin(&args[1..]),
        "snapshot" => snapshot(&args[1..]),
        "apply" => apply(&args[1..]),
        "audit" => audit(&args[1..]),
        "config" => config(&args[1..]),
        "call" => call(&args[1..]),
        "registry" => registry(&args[1..]),
        "launch" => launch(&args[1..]),
        "autostart" => autostart(&args[1..]),
        "migrate" => migrate(&args[1..]),
        "build" => build_cmd(&args[1..]),
        "install" => install_cmd(&args[1..], false),
        "update" => install_cmd(&args[1..], true),
        "backend" => backend(&args[1..]),
        "repo" => repo_command(&args[1..]),
        "trust" => trust(&args[1..]),
        "tui" => tui_command(&args[1..]),
        "init" => init_command(&args[1..]),
        "data-dir" => data_dir_command(&args[1..]),
        "vkernel" => vkernel_command(&args[1..], false),
        "instance" => vkernel_command(&args[1..], true),
        other => Err(format!("unknown command: {other}")),
    }
}

fn print_help() {
    println!("usage:");
    println!("  clevis rpc generate <plugin-dir|bundle-dir> | check <plugin-dir|bundle-dir>");
    println!("  clevis idl export <plugin-dir> [--out FILE]");
    println!("  clevis sdk list | generate <plugin-dir> --lang L --out DIR [--mode M] [--package P] [--transport T]");
    println!("  clevis sdk check <plugin-dir> --lang L --out DIR [--mode M]; sdk pack <plugin-dir> --lang L --out DIR");
    println!("  clevis grant/revoke <plugin-id> <service|aggregate-path> [--socket PATH]");
    println!("  clevis scope list | get <path> | set <path> [--vkernel ID] [--execution local|worker-group:ID] [--default-grant PATH]... | remove <path> [--socket PATH]");
    println!("  clevis plugin admit <plugin-id> --mount /system/<path> [--library PATH] [--manifest FILE] [--socket PATH]");
    println!("  clevis plugin reload <plugin-id|--all> [--library PATH] [--manifest FILE] [--socket PATH]");
    println!(
        "  clevis plugin rollback|enable|unload|disable <plugin-id> [--force] [--socket PATH]"
    );
    println!("  clevis plugin status [--socket PATH]");
    println!("  clevis plugin load <package-dir> [--message TEXT] [--socket PATH]");
    println!("  clevis plugin catalog [--socket PATH]");
    println!("  clevis snapshot [list|show|diff|replay|restore] [options] [--socket PATH]");
    println!("  clevis apply -f FILE [--vkernel ID] [--dry-run] [--prune] [--namespace NS] [--socket PATH]");
    println!("  clevis audit [--limit N] [--plugin-id ID] [--action NAME] [--socket PATH]");
    println!("  clevis config get <plugin-id> | set <plugin-id> --file FILE [--no-reload] | reload [--socket PATH]");
    println!(
        "  clevis call <service> <method> [--payload TEXT|--hex HEX] [--as CALLER] [--socket PATH]"
    );
    println!("  clevis registry list|show|register|package|desktop ...");
    println!("  clevis launch <entry-id> [--socket PATH]");
    println!("  clevis autostart list|enable <entry-id>|disable <entry-id> [--socket PATH]");
    println!("  clevis migrate status [--socket PATH]");
    println!("  clevis build <source> [--out DIR] [--backend cargo|npm|git|local] [--rev REV]");
    println!("  clevis install|update <package-dir> [--socket PATH]");
    println!("  clevis backend list | info <name>");
    println!("  clevis trust keygen --out FILE | sign <lib> --key FILE | verify <plugin-id> | verify-file <lib> --pubkey FILE");
    println!("  clevis repo <init|config|import-legacy|publish|import-path|list|status|show|diff|rollback|gc|resolve> ... (see clevis repo help)");
    println!("  clevis tui [attach] [--socket PATH]");
    println!("  clevis init --data-dir PATH [--config-root DIR | --config FILE]");
    println!(
        "  clevis data-dir show|status | migrate <NEW_PATH> [--config-root DIR | --config FILE]"
    );
    println!("  clevis vkernel list|status|create|start|stop|delete|enable|disable|switch|current|config|grant|revoke|install|uninstall|backup|restore|upgrade|rollback|services|gc|call|data ...");
    println!("  clevis instance ... (compatibility alias for vkernel)");
    println!(
        "global: --token TOKEN | --token-file FILE (or CLEVIS_CONTROL_TOKEN, or <socket>.token)"
    );
}

mod cli_codegen;
mod cli_ops;
mod cli_plugin;
mod cli_registry;
mod cli_repo;
mod cli_support;
mod cli_vkernel;

use cli_codegen::*;
use cli_ops::*;
use cli_plugin::*;
use cli_registry::*;
use cli_repo::*;
use cli_support::*;
use cli_vkernel::*;
