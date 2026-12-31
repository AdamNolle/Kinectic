"""Run a complete local MCP exchange on synthetic geometry, without camera access."""
import base64
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

exe = Path(sys.argv[1]).resolve()
with tempfile.TemporaryDirectory() as folder:
    scan = "test vessel.ply"
    subprocess.run([sys.executable, Path(__file__).with_name("fixture.py"), Path(folder)/scan], check=True)
    requests = []
    def send(method, params, notice=False):
        r = dict(jsonrpc="2.0", method=method, params=params)
        if not notice:
            r["id"] = len(requests)+1
        requests.append(json.dumps(r))

    send("initialize", dict(protocolVersion="2025-11-25", capabilities={},
                            clientInfo={"name":"test", "version":"1"}))
    send("notifications/initialized", {}, True)
    send("tools/list", {})
    send("resources/list", {})
    send("resources/read", {"uri":"kinectic://scans/test%20vessel.ply"})
    send("prompts/list", {})
    send("prompts/get", {"name":"review_scan","arguments":{"scan":scan}})
    for name, args in [
        ("list_scans", {}),
        ("inspect_scan", dict(scan=scan)),
        ("nearest_vertex",dict(scan=scan,point_m=[0,0,0])),
    ("scan_boundaries",dict(scan=scan)),
    ("measure_distance", dict(scan=scan,vertex_a=0,vertex_b=168*162)),
        ("section_at_height", dict(scan=scan,height_fraction=0.55)),
        ("preview_scan",dict(scan=scan)),
        ("export_scan",dict(scan=scan,output="mesh.obj")),
        ("export_cad_bundle",dict(scan=scan,output="cad"))
    ]:
        send("tools/call", dict(name=name, arguments=args))
    run = subprocess.run([exe,"--mcp",folder], input="\n".join(requests)+"\n", capture_output=True, text=True,
                         env={**os.environ, "KINECT_ALLOW_CAPTURE":"0"}, timeout=30, check=True)
    responses = [json.loads(line) for line in run.stdout.splitlines()]
    assert len(responses)==len(requests)-1
    for r in responses:
        assert "result" in r and not r["result"].get("isError"),str(r)[:500]
    assert responses[2]["result"]["resources"][0]["uri"] == "kinectic://scans/test%20vessel.ply"
    tools=responses[1]["result"]["tools"]
    assert len(tools)==9 and all(t["name"]!="capture_scan" for t in tools)
    nearest = responses[-7]["result"]["structuredContent"]
    assert nearest["material_hint"] and not nearest["material_identification_verified"]
    picture=responses[-3]["result"]["content"][0]
    assert base64.b64decode(picture["data"]).startswith(b"\x89PNG")
    assert (Path(folder)/"mesh.obj").stat().st_size>1000
    assert (Path(folder)/"cad/scan.scad").exists()
    print("MCP passed",len(responses),"requests including all",len(tools),"default tools.")
    print(responses[-4]["result"]["content"][0]["text"])
