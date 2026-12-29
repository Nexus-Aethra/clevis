#!/usr/bin/env bash
# LEGACY: exercises removed HostSystem control flows; not yet migrated to Kernel-only serve (not run by CI/release).
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

if [ -z "${CARGO:-}" ]; then
  if [ -x /home/wpp/.rustup/toolchains/1.100.1-x86_64-unknown-linux-gnu/bin/cargo ]; then
    CARGO=/home/wpp/.rustup/toolchains/1.100.1-x86_64-unknown-linux-gnu/bin/cargo
  else
    CARGO="$(command -v cargo)"
  fi
fi
RUSTC="${RUSTC:-/home/wpp/.rustup/toolchains/1.100.1-x86_64-unknown-linux-gnu/bin/rustc}"
export RUSTC

if [ "${CLEVIS_SKIP_BUILD:-0}" != "1" ]; then
  "$CARGO" build --release --workspace >/dev/null
fi

EXT="$ROOT/.clevis-gateway"
rm -rf "$EXT"
mkdir -p "$EXT/plugins/sys/nexusdb" "$EXT/plugins/sys/cli-control" \
  "$EXT/plugins/common/storage" "$EXT/plugins/common/registry" \
  "$EXT/plugins/common/clevis-gateway" \
  "$EXT/plugins/example/gateway-client" "$EXT/plugins/example/storage-demo" \
  "$EXT/data" "$EXT/keys"

cp plugins/sys/nexusdb/plugin.clevis "$EXT/plugins/sys/nexusdb/"
ln -sf "$ROOT/target/release/libclevis_system_nexusdb.so" "$EXT/plugins/sys/nexusdb/"
cp plugins/sys/cli-control/plugin.clevis "$EXT/plugins/sys/cli-control/"
ln -sf "$ROOT/target/release/libclevis_cli_control.so" "$EXT/plugins/sys/cli-control/"
cp plugins/common/storage/plugin.clevis "$EXT/plugins/common/storage/"
ln -sf "$ROOT/target/release/libclevis_common_storage.so" "$EXT/plugins/common/storage/"
cp plugins/common/registry/plugin.clevis "$EXT/plugins/common/registry/"
ln -sf "$ROOT/target/release/libclevis_common_registry.so" "$EXT/plugins/common/registry/"
cp plugins/common/clevis-gateway/plugin.clevis "$EXT/plugins/common/clevis-gateway/"
ln -sf "$ROOT/target/release/libclevis_common_gateway.so" "$EXT/plugins/common/clevis-gateway/"

cp plugins/example/gateway-client/plugin.clevis "$EXT/plugins/example/gateway-client/"
cp plugins/example/storage-demo/plugin.clevis "$EXT/plugins/example/storage-demo/"
cp "$ROOT/target/release/libclevis_plugin_gateway_client.so" "$EXT/libclevis_plugin_gateway_client.so"
cp "$ROOT/target/release/libclevis_plugin_storage_demo.so" "$EXT/libclevis_plugin_storage_demo.so"
ln -sf "$EXT/libclevis_plugin_gateway_client.so" "$EXT/plugins/example/gateway-client/"
ln -sf "$EXT/libclevis_plugin_storage_demo.so" "$EXT/plugins/example/storage-demo/"

KEY="$EXT/demo.key"
./target/release/clevis trust keygen --out "$KEY" >/dev/null
cp "$KEY.pub" "$EXT/keys/demo.pub"
./target/release/clevis trust sign "$EXT/libclevis_plugin_gateway_client.so" --key "$KEY" >/dev/null
./target/release/clevis trust sign "$EXT/libclevis_plugin_storage_demo.so" --key "$KEY" >/dev/null

cat > "$EXT/clevis.conf" <<'EOF'
plugin_dir ${CLEVIS_GATEWAY_PLUGIN_DIR}
data_dir ${CLEVIS_GATEWAY_DATA_DIR}
control_socket ${CLEVIS_GATEWAY_SOCKET}
db_shards 1
trust_policy strict
trusted_keys ./keys/demo.pub
retire_delay_ms 400
drain_timeout_ms 2000
EOF

export CLEVIS_GATEWAY_PLUGIN_DIR="$EXT/plugins"
export CLEVIS_GATEWAY_DATA_DIR="$EXT/data"
export CLEVIS_GATEWAY_SOCKET="$EXT/control.sock"
export CLEVIS_CONFIG="$EXT/clevis.conf"
SOCK="$EXT/control.sock"

./target/release/clevis-host serve --config "$EXT/clevis.conf" > "$EXT/host.log" 2>&1 &
HOST_PID=$!
trap 'kill "$HOST_PID" 2>/dev/null || true' EXIT
for _ in $(seq 1 80); do
  [ -S "$SOCK" ] && break
  sleep 0.1
done
if [ ! -S "$SOCK" ]; then
  cat "$EXT/host.log" >&2
  exit 1
fi

cat > "$EXT/verify.py" <<'PY'
import json
import os
import subprocess

ROOT = os.getcwd()
CLEVIS = os.path.join(ROOT, "target", "release", "clevis")
SOCK = os.environ["CLEVIS_GATEWAY_SOCKET"]


def run_clevis(args):
    return subprocess.run(
        [CLEVIS, *args],
        capture_output=True,
        text=True,
        cwd=ROOT,
    )


def call_ok(service, method, payload_obj, caller):
    proc = run_clevis([
        "call",
        service,
        method,
        "--payload",
        json.dumps(payload_obj),
        "--as",
        caller,
        "--socket",
        SOCK,
    ])
    if proc.returncode != 0:
        raise AssertionError(
            f"call failed ({service} {method} as {caller}): rc={proc.returncode} "
            f"stdout={proc.stdout!r} stderr={proc.stderr!r}"
        )
    outer = json.loads(proc.stdout)
    assert outer.get("ok") is True, outer
    assert isinstance(outer.get("bytes"), int), outer
    inner = outer.get("payload", "")
    try:
        return json.loads(inner)
    except (TypeError, json.JSONDecodeError):
        return inner


def call_err(service, method, payload_obj, caller):
    proc = run_clevis([
        "call",
        service,
        method,
        "--payload",
        json.dumps(payload_obj),
        "--as",
        caller,
        "--socket",
        SOCK,
    ])
    out = (proc.stdout or "") + (proc.stderr or "")
    if proc.returncode == 0:
        raise AssertionError(
            f"expected call failure ({service} {method} as {caller}), got output={out!r}"
        )
    return out


def cli_ok(*args):
    proc = run_clevis([*args, "--socket", SOCK])
    if proc.returncode != 0:
        raise AssertionError(
            f"cli failed ({args}): rc={proc.returncode} "
            f"stdout={proc.stdout!r} stderr={proc.stderr!r}"
        )
    return proc.stdout


def cli_err(*args):
    proc = run_clevis([*args, "--socket", SOCK])
    out = (proc.stdout or "") + (proc.stderr or "")
    if proc.returncode == 0:
        raise AssertionError(f"expected cli failure ({args}), got output={out!r}")
    return out


def invoke_ok(service, method, payload, caller="gateway-client", **extra):
    request = {"service": service, "method": method, "payload": payload}
    request.update(extra)
    response = call_ok("/common/clevis-gateway", "invoke", request, caller)
    assert isinstance(response, dict) and "output" in response, response
    return response["output"]


def invoke_err(service, method, payload, caller="gateway-client", **extra):
    request = {"service": service, "method": method, "payload": payload}
    request.update(extra)
    return call_err("/common/clevis-gateway", "invoke", request, caller)


def assert_descriptor_shape(response):
    assert set(response.keys()) == {"services"}, response
    for service in response["services"]:
        assert set(service.keys()) <= {
            "path",
            "version",
            "description",
            "provider",
            "methods",
        }, service
        for method in service["methods"]:
            assert set(method.keys()) <= {
                "name",
                "kind",
                "description",
                "input_schema",
            }, method


def has_event(events, predicate, label):
    matches = [event for event in events if predicate(event)]
    assert matches, f"missing audit event: {label}; events={json.dumps(events, indent=2)}"
    return matches


print("== gateway 1: common gateway and ordinary client trust classes ==")
snapshot = json.loads(cli_ok("snapshot"))
plugins = {item["plugin_id"]: item for item in snapshot["plugins"]}
gateway = plugins["clevis-gateway"]
assert gateway["trust_class"] == "system", gateway
assert gateway["path"] == "/common/clevis-gateway", gateway
assert "/common/clevis-gateway" in gateway["services"], gateway
client = plugins["gateway-client"]
assert client["trust_class"] == "ordinary", client
assert client["path"] == "/demo/gateway-client", client
assert "/demo/gateway-client" in client["services"], client

print("== gateway 2: ungranted caller is denied ==")
out = call_err("/common/clevis-gateway", "discover", {}, "gateway-client")
assert "PERMISSION_DENIED" in out, out

grant = json.loads(cli_ok("grant", "gateway-client", "/common/clevis-gateway"))
assert grant.get("ok") is True, grant

print("== gateway 3: discover describes active interfaces without leaking state ==")
discover = call_ok("/common/clevis-gateway", "discover", {}, "gateway-client")
discover_text = json.dumps(discover)
assert "payload_value" not in discover_text, discover_text
assert_descriptor_shape(discover)
services = {service["path"]: service for service in discover["services"]}
assert "/demo/gateway-client" in services, sorted(services)
assert "/common/clevis-gateway" in services, sorted(services)
client_desc = services["/demo/gateway-client"]
assert client_desc["provider"] == "gateway-client", client_desc
assert client_desc["version"] == 1, client_desc
assert client_desc.get("description"), client_desc
methods = {method["name"]: method for method in client_desc["methods"]}
for name in ("echo", "typed_echo", "slow", "cancelled"):
    assert name in methods, sorted(methods)
for method in methods.values():
    assert method["kind"] == "rpc", method
    assert "input" in method["description"] and "output" in method["description"], method
schema = methods["typed_echo"]["input_schema"]
assert schema["type"] == "object", schema
properties = set(schema["properties"].keys())
assert {"name", "count", "tags", "note"}.issubset(properties), schema
required = set(schema["required"])
assert {"name", "count", "tags"}.issubset(required), schema
assert "note" not in required, schema
assert schema["additionalProperties"] is False, schema

filtered = call_ok(
    "/common/clevis-gateway", "discover", {"query": "TYPED_ECHO"}, "gateway-client"
)
filtered_paths = [service["path"] for service in filtered["services"]]
assert "/demo/gateway-client" in filtered_paths, filtered_paths
assert "/common/storage" not in filtered_paths, filtered_paths

print("== gateway 4: describe service and method ==")
described = call_ok(
    "/common/clevis-gateway",
    "describe",
    {"service": "/demo/gateway-client"},
    "gateway-client",
)
assert described["service"]["path"] == "/demo/gateway-client", described
assert len(described["service"]["methods"]) == 4, described
described_method = call_ok(
    "/common/clevis-gateway",
    "describe",
    {"service": "/demo/gateway-client", "method": "typed_echo"},
    "gateway-client",
)
only_methods = described_method["service"]["methods"]
assert len(only_methods) == 1, described_method
assert only_methods[0]["name"] == "typed_echo", only_methods
assert "input_schema" in only_methods[0], only_methods
out = call_err(
    "/common/clevis-gateway",
    "describe",
    {"service": "/no/such/service"},
    "gateway-client",
)
assert "NOT_FOUND" in out, out
out = call_err(
    "/common/clevis-gateway",
    "describe",
    {"service": "/demo/gateway-client", "method": "nope"},
    "gateway-client",
)
assert "METHOD_NOT_FOUND" in out, out

print("== gateway 5: import policy cannot be bypassed by grant ==")
import_caller = "storage-demo"
import_grant = json.loads(cli_ok("grant", import_caller, "/common/clevis-gateway"))
assert import_grant.get("ok") is True, import_grant
out = call_err("/common/clevis-gateway", "discover", {}, import_caller)
assert "POLICY_DENIED" in out, out
assert "manifest imports" in out, out

print("== gateway 6: ungranted targets and system boundary are denied ==")
out = invoke_err(
    "/common/registry", "list", {"owner": "", "kind": "", "prefix": ""}
)
assert "PERMISSION_DENIED" in out, out
out = invoke_err("/system/cli/status", "status", {})
assert "PERMISSION_DENIED" in out, out

print("== gateway 7: granted target invokes typed, optional and raw echo ==")
target_grant = json.loads(cli_ok("grant", "gateway-client", "/demo/gateway-client"))
assert target_grant.get("ok") is True, target_grant
typed_payload = {"name": "banana", "count": 3, "tags": ["a", "b"], "note": "ok"}
output = invoke_ok("/demo/gateway-client", "typed_echo", typed_payload)
assert output == typed_payload, output
output = invoke_ok(
    "/demo/gateway-client", "typed_echo", {"name": "no-note", "count": 1, "tags": []}
)
assert output["name"] == "no-note", output
assert output["count"] == 1, output
assert output["tags"] == [], output
assert output["note"] is None, output
output = invoke_ok("/demo/gateway-client", "echo", {"hello": "world"})
assert output == {"hello": "world"}, output

print("== gateway 7b: target observes the real caller identity and mount ==")
registry_grant = json.loads(cli_ok("grant", "gateway-client", "/common/registry"))
assert registry_grant.get("ok") is True, registry_grant
probe_entry = {
    "owner": "",
    "id": "gateway.probe",
    "kind": "launch",
    "title": "Gateway Probe",
    "description": "Caller identity propagation check",
    "icon": "gateway-probe",
    "target_service": "/demo/gateway-client",
    "target_method": "echo",
    "payload": "",
    "order": 40,
    "enabled": True,
    "localized": [],
    "icon_png": "",
    "package": {
        "name": "gateway-probe",
        "version": "0.1.0",
        "vendor": "Clevis",
        "homepage": "",
        "license": "LicenseRef-Proprietary",
        "categories": "Utility;",
    },
    "socket": "",
}
registered = invoke_ok("/common/registry", "register", probe_entry)
assert registered is True, registered
stored = json.loads(cli_ok("registry", "show", "gateway.probe"))
assert stored["owner"] == "gateway-client", stored
assert stored["owner_mount"] == "/demo/gateway-client", stored
assert stored["title"] == "Gateway Probe", stored

print("== gateway 8: invalid arguments never leak payload values ==")
secret = "GATEWAY_SECRET_MARKER_4f8a"
out = invoke_err(
    "/demo/gateway-client",
    "typed_echo",
    {"name": secret, "tags": []},
)
assert "INVALID_ARGUMENTS" in out, out
assert "payload.count" in out, out
assert secret not in out, out
out = invoke_err(
    "/demo/gateway-client",
    "typed_echo",
    {"name": "x", "count": "bad", "tags": []},
)
assert "INVALID_ARGUMENTS" in out, out
assert "payload.count" in out, out
assert secret not in out, out

print("== gateway 9: invocation errors ==")
out = invoke_err("/no/such", "echo", {})
assert "NOT_FOUND" in out, out
out = invoke_err("/demo/gateway-client", "nope", {})
assert "METHOD_NOT_FOUND" in out, out
out = invoke_err(
    "/demo/gateway-client",
    "typed_echo",
    {"name": "banana", "count": 3, "tags": ["a", "b"], "note": "ok"},
    version=2,
)
assert "VERSION_MISMATCH" in out, out
out = invoke_err("/demo/gateway-client", "slow", {}, timeout_ms=50)
assert "TIMEOUT" in out, out
out = invoke_err("/demo/gateway-client", "cancelled", {})
assert "CANCELLED" in out, out

print("== gateway 10: large payload is audited without content ==")
large_payload = {"marker": "AUDIT_LARGE_MARKER_9c2f", "blob": "X" * 4096}
output = invoke_ok("/demo/gateway-client", "echo", large_payload)
assert output == large_payload, "large echo output mismatch"

print("== gateway 11: scope inherited grant ==")
scope_set = json.loads(
    cli_ok("scope", "set", "/demo", "--default-grant", "/demo/gateway-client")
)
assert scope_set.get("ok") is True, scope_set
revoked = json.loads(cli_ok("revoke", "gateway-client", "/demo/gateway-client"))
assert revoked.get("ok") is True, revoked
assert revoked.get("removed") is True, revoked
assert revoked.get("effective") is True, revoked
inherited_payload = {"name": "scope", "count": 2, "tags": ["x"], "note": "inherited"}
output = invoke_ok("/demo/gateway-client", "typed_echo", inherited_payload)
assert output == inherited_payload, output

print("== gateway 12: audit trail ==")
invoke_raw = cli_ok("audit", "--action", "gateway.invoke", "--limit", "200")
invoke_events = json.loads(invoke_raw)["events"]
has_event(
    invoke_events,
    lambda event: event["actor"] == "gateway-client"
    and event["target"] == "/demo/gateway-client::typed_echo"
    and event["outcome"] == "ok"
    and "mount=/demo/gateway-client" in event["detail"]
    and "bytes=" in event["detail"],
    "typed_echo ok",
)
has_event(
    invoke_events,
    lambda event: event["actor"] == "gateway-client"
    and event["target"] == "/common/registry::list"
    and event["outcome"] == "denied"
    and "code=PERMISSION_DENIED" in event["detail"],
    "registry list denied",
)
has_event(
    invoke_events,
    lambda event: event["actor"] == "gateway-client"
    and event["target"] == "/system/cli/status::status"
    and event["outcome"] == "denied"
    and "code=PERMISSION_DENIED" in event["detail"],
    "system status denied",
)
has_event(
    invoke_events,
    lambda event: event["actor"] == "gateway-client"
    and event["target"] == "/demo/gateway-client::nope"
    and event["outcome"] == "error"
    and "code=METHOD_NOT_FOUND" in event["detail"],
    "unknown method error",
)
has_event(
    invoke_events,
    lambda event: event["actor"] == "gateway-client"
    and event["target"] == "/demo/gateway-client::slow"
    and event["outcome"] == "error"
    and "code=TIMEOUT" in event["detail"],
    "timeout error",
)
has_event(
    invoke_events,
    lambda event: event["actor"] == "gateway-client"
    and event["target"] == "/demo/gateway-client::typed_echo"
    and event["outcome"] == "error"
    and "code=INVALID_ARGUMENTS" in event["detail"],
    "invalid arguments error",
)
has_event(
    invoke_events,
    lambda event: event["actor"] == "gateway-client"
    and event["target"] == "/demo/gateway-client::typed_echo"
    and event["outcome"] == "error"
    and "code=VERSION_MISMATCH" in event["detail"],
    "version mismatch error",
)
has_event(
    invoke_events,
    lambda event: event["actor"] == "gateway-client"
    and event["target"] == "/demo/gateway-client::cancelled"
    and event["outcome"] == "error"
    and "code=CANCELLED" in event["detail"],
    "cancelled error",
)

discover_raw = cli_ok("audit", "--action", "gateway.discover", "--limit", "200")
discover_events = json.loads(discover_raw)["events"]
has_event(
    discover_events,
    lambda event: event["actor"] == "gateway-client"
    and event["target"] == "*"
    and event["outcome"] == "ok",
    "discover ok",
)

describe_raw = cli_ok("audit", "--action", "gateway.describe", "--limit", "200")
describe_events = json.loads(describe_raw)["events"]
has_event(
    describe_events,
    lambda event: event["actor"] == "gateway-client"
    and event["outcome"] == "ok"
    and (
        event["target"] == "/demo/gateway-client"
        or "::typed_echo" in event["target"]
    ),
    "describe ok",
)

for raw, events in (
    (invoke_raw, invoke_events),
    (discover_raw, discover_events),
    (describe_raw, describe_events),
):
    assert secret not in raw, "secret marker leaked into audit output"
    assert "AUDIT_LARGE_MARKER_9c2f" not in raw, "large marker leaked into audit output"
    assert ("X" * 64) not in raw, "large payload blob leaked into audit output"
    for event in events:
        assert len(event["detail"]) <= 512, event
        forbidden_fields = {
            "payload",
            "payload_value",
            "payload_hex",
            "state",
            "config",
        }
        assert not (forbidden_fields & set(event.keys())), event
PY

if ! python3 "$EXT/verify.py"; then
  echo "---- host.log ----" >&2
  cat "$EXT/host.log" >&2
  exit 1
fi

echo "gateway verification passed"