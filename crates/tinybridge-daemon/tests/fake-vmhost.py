"""Stand-in for tinybridge-vmhost: same process model, socket, PID file and RPC replies,
but no VM. Everything it does is appended to events.log as "<pid> <event> <disk>".

An environment named "ignores-stop" never powers off, "misses-first-stop" only reacts to
the second request, and "fails-start" can't start.
"""
import json, os, socket, sys, threading, time

name = os.environ["TINYBRIDGE_ENV_ID"]
folder = os.environ["FAKE_VMHOST_DIR"]
path = f"{folder}/{name}.sock"
state = "Stopped"
stop_requests = 0


def log(event):
    with open(f"{folder}/events.log", "a") as f:
        f.write(f"{os.getpid()} {event} {os.environ['TINYBRIDGE_DISK_PATH']}\n")


try:
    os.kill(int(open(path + ".pid").read()), 0)
    sys.exit("another instance is already running")
except (OSError, ValueError):
    pass
if os.path.exists(path):
    os.remove(path)
with open(path + ".pid", "w") as f:
    f.write(str(os.getpid()))
log("spawn")
with open(os.environ["TINYBRIDGE_SERIAL_LOG_PATH"], "a") as f:
    f.write("booting\n")


def power_off():
    global state
    time.sleep(0.3)
    log("powered-off")
    state = "Stopped"


def serve(conn):
    global state, stop_requests
    for line in conn.makefile():
        method = json.loads(line)["method"]
        reply = {"result": "ok"}
        if method == "vmhost.status":
            reply = {"result": {"state": state, "ip_address": None}}
        elif method == "vmhost.start" and name == "fails-start":
            reply = {"error": {"code": -32000, "message": "simulated failure"}}
        elif method == "vmhost.start":
            state = "Running"
        elif method == "vmhost.stop":
            log("stop-requested")
            stop_requests += 1
            needed = {"ignores-stop": None, "misses-first-stop": 2}.get(name, 1)
            if stop_requests == needed:
                threading.Thread(target=power_off, daemon=True).start()
        conn.sendall((json.dumps({"jsonrpc": "2.0", "id": 1, **reply}) + "\n").encode())


server = socket.socket(socket.AF_UNIX)
server.bind(path)
server.listen(8)
while True:
    connection, _ = server.accept()
    threading.Thread(target=serve, args=(connection,), daemon=True).start()
