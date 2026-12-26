"""更新核心測試：在本機起一個假的發布伺服器，執行 build/test_update.exe。私有專案的測試使用假的 gh.exe，不連到 GitHub。用法：python tests/test_update.py"""
import hashlib, http.server, os, pathlib, shutil, subprocess, sys, threading, time
ROOT = pathlib.Path(__file__).resolve().parent.parent
EXE = bytes(range(256)) * 1200; NAME = "Chuanye-Setup-9.8.7.exe"
def manifest(b): return f"version=9.8.7\nsize={len(b)}\nsha256={hashlib.sha256(b).hexdigest()}\n".encode()
class H(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    def log_message(self, *a): pass
    def send(self, code, body=b"", length=None, **h):
        self.send_response(code); self.send_header("Content-Length", str(len(body) if length is None else length))
        for k, v in h.items(): self.send_header(k, v)
        self.end_headers(); self.wfile.write(body)
    def do_GET(self):
        _, case, rest = self.path.split("/", 2)
        if rest == "latest/download/update.txt":
            if case == "none": return self.send(404)
            if case == "busy": return self.send(503)
            if case == "html": return self.send(200, b"<html>login</html>")
            if case == "huge": return self.send(200, b"x" * 100000)
            return self.send(302, Location=f"/{case}/asset/update.txt")      # GitHub 也是先轉址
        if rest == "asset/update.txt": return self.send(200, manifest(EXE))
        if rest != f"download/v9.8.7/{NAME}" and rest != "asset/exe" or case == "noexe": return self.send(404)
        if case == "good" and rest != "asset/exe": return self.send(302, Location="/good/asset/exe")
        if case == "tampered": return self.send(200, EXE[:-1] + b"!")
        if case == "long": return self.send(200, EXE + b"more")
        if case == "short": self.close_connection = True; return self.send(200, EXE[:1000], length=len(EXE))
        if case == "slow":
            self.send(200, EXE[:5000], length=len(EXE)); self.wfile.flush()
            try:
                for i in range(5000, len(EXE), 2000): time.sleep(.02); self.wfile.write(EXE[i:i + 2000])
            except OSError: pass
            return
        self.send(200, EXE)
def serve(port=0):
    s = http.server.ThreadingHTTPServer(("127.0.0.1", port), H); s.handle_error = lambda *a: None; s.daemon_threads = True; threading.Thread(target=s.serve_forever, daemon=True).start(); return s
if __name__ == "__main__":
    s = serve(); d = ROOT / "build/tmp/upd"; d.mkdir(parents=True, exist_ok=True)
    gh = ROOT / "build/tmp/fake-gh"; gh.mkdir(exist_ok=True); shutil.copyfile(ROOT / "build/test_update.exe", gh / "gh.exe"); (gh / "update.txt").write_bytes(manifest(EXE)); (gh / NAME).write_bytes(EXE)
    env = {**os.environ, "PATH": f"{gh}{os.pathsep}{os.environ['PATH']}"}
    sys.exit(subprocess.run([str(ROOT / "build/test_update.exe"), str(d), f"http://127.0.0.1:{s.server_address[1]}"], env=env, timeout=100).returncode)
