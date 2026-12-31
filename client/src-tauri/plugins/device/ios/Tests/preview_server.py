# SPDX-License-Identifier: Apache-2.0
# A stand-in for the phone's private preview relay, with files to download.
# It keeps the relay's gate (a one-time address, a strict cookie, same-origin
# requests only) and its content policy. Prints the port it listens on.
import gzip
import hashlib
import sys
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

SECRET = "opensesame"
POLICY = (
    "default-src 'self' data: blob:; script-src 'self' 'unsafe-inline' 'unsafe-eval' blob:; "
    "style-src 'self' 'unsafe-inline'; connect-src 'self'; object-src 'none'; base-uri 'self'; "
    "form-action 'self'"
)
APK = "application/vnd.android.package-archive"
BIG = 69_300_000


def body(size):
    return (bytes(range(256)) * (size // 256 + 1))[:size]


PAGE = """<!doctype html><meta name=viewport content="width=device-width">
<style>body{font:17px system-ui;margin:24px;background:#f4f7f4;color:#17301f}
a,button{display:block;margin:14px 0;padding:14px;border:0;border-radius:12px;background:#1f7a4d;
color:#fff;font:inherit;text-decoration:none;text-align:center}</style>
<h1>Build ready</h1>
<a id=slow href="/slow.apk" download>Download APK · 69.3 MB</a>
<a id=attached href="/attached?key=1">Attachment</a>
<a id=named href="/plain" download="Notes from today.txt">Named by the link</a>
<a id=both href="/attached" download="wrong.txt">Named by both</a>
<a id=bare href="/bare" download="Right.csv">Attachment without a name</a>
<a id=app href="/app.apk">A type the page can’t show</a>
<a id=utf8 href="/utf8">Name in another alphabet</a>
<a id=nasty href="/nasty">Name with tricks</a>
<a id=zipped href="/zipped" download="zipped.json">Compressed reply</a>
<a id=missing href="/missing.apk" download>Missing</a>
<a id=gone href="/gone">Missing attachment</a>
<a id=cut href="/cut.bin" download>Cut off</a>
<a id=cutchunk href="/cutchunk.bin" download>Cut off, size unknown</a>
<a id=unknown href="/unknown.bin" download>Size unknown</a>
<a id=here href="/here" download>Moved here</a>
<a id=away href="/away" download>Moved away</a>
<a id=huge href="/huge.bin" download>Too large</a>
<a id=once href="/once.bin" download>Fails once</a>
<a id=data href="data:text/csv,a%2Cb%0A1%2C2" download="table.csv">Data</a>
<form id=form method=post action="/posted"><button>Posted form</button></form>
<button id=blob onclick="blob('made.txt', true)">Blob</button>
<button id=two onclick="blob('one.txt', true, 'one ', 4e6);
 setTimeout(() => blob('two.txt', true, 'two ', 1000), 1500)">Two files</button>
<button id=burst onclick="blob('lost.txt', true); blob('last.txt', true)">Two files at once</button>
<button id=greedy ontouchstart="blob('first.txt', true)"
 onclick="setTimeout(() => blob('second.txt', true), 1500)">Two from one touch</button>
<a id=popup href="/attached" target=_blank>New tab</a>
<script>
function blob(name, revoke, text = 'made in the page\\n', times = 1000) {
  const a = document.createElement('a');
  a.href = URL.createObjectURL(new Blob([text.repeat(times)], {type: 'text/plain'}));
  a.download = name;
  a.click();
  if (revoke) URL.revokeObjectURL(a.href);
}
function link(url) {
  const a = document.createElement('a');
  a.href = url; a.download = ''; a.click();
}
function inside(url) {
  const f = document.createElement('iframe');
  f.hidden = true; f.src = url; document.body.append(f);
}
</script>"""


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    failed_once = False
    up = False
    sent = 0

    def log_message(self, *_):
        pass

    def reply(self, status, data=b"", kind="text/plain", **headers):
        self.send_response(status)
        self.send_header("Content-Type", kind)
        headers.setdefault("Content_Length", str(len(data)))
        for name, value in headers.items():
            if value is not None:
                self.send_header(name.replace("_", "-"), value)
        self.send_header("Content-Security-Policy", POLICY)
        self.send_header("Referrer-Policy", "no-referrer")
        self.end_headers()
        self.wfile.write(data)

    def admitted(self):
        site = self.headers.get("Sec-Fetch-Site", "none")
        cookies = [c.strip() for c in self.headers.get("Cookie", "").split(";")]
        ok = (
            self.headers.get("Host") == f"127.0.0.1:{self.server.server_port}"
            and f"preview_x={SECRET}" in cookies
            and site in ("same-origin", "none")
        )
        if not ok:
            print("refused", self.command, self.path, site, "cookie" if cookies != [""] else "no cookie",
                  file=sys.stderr, flush=True)
            self.reply(403, b"Preview access refused")
        return ok

    def do_POST(self):
        self.rfile.read(int(self.headers.get("Content-Length", 0)))
        if not self.admitted():
            return
        if self.path == "/later":
            Handler.sent += 1
            self.reply(502, b"The computer could not reach this page")
        elif self.path == "/sent":
            self.reply(200, str(Handler.sent).encode())
        else:
            self.reply(200, b"posted\n", Content_Disposition='attachment; filename="posted.txt"')

    def chunk(self, data):
        self.wfile.write(b"%x\r\n%s\r\n" % (len(data), data))

    def do_GET(self):
        path = self.path.split("?")[0]
        if path == f"/{SECRET}/":
            return self.reply(303, Location="/",
                              Set_Cookie=f"preview_x={SECRET}; HttpOnly; SameSite=Strict; Path=/")
        if path in ("/up", "/down"):
            Handler.up = path == "/up"
            return self.reply(200)
        if not self.admitted():
            return None
        if path in ("/later", "/dropped"):
            if Handler.up:
                return self.reply(200, b"<h1>Back again</h1>", "text/html")
            if path == "/later":
                return self.reply(502, b"The computer could not reach this page")
            self.close_connection = True
            return None
        if path == "/broken":
            return self.reply(500, b"<h1>The page's own error</h1>", "text/html")
        octets = "application/octet-stream"
        if path == "/":
            return self.reply(200, PAGE.encode(), "text/html; charset=utf-8")
        if path == "/attached":
            return self.reply(200, body(300_000), "text/plain",
                              Content_Disposition='attachment; filename="Report 1.bin"')
        if path == "/plain":
            return self.reply(200, b"plain text\n")
        if path == "/bare":
            return self.reply(200, b"a,b\n", "text/csv", Content_Disposition="attachment")
        if path in ("/app.apk", "/moved.apk"):
            return self.reply(200, body(500_000), APK)
        if path == "/utf8":
            return self.reply(200, b"x", octets, Content_Disposition=
                              "attachment; filename=\"fallback.pdf\"; filename*=UTF-8''%C3%98phio%20r%C3%A9sum%C3%A9.pdf")
        if path == "/nasty":
            return self.reply(200, b"x", octets, Content_Disposition=
                              "attachment; filename*=UTF-8''..%2F..%2F.hidden%E2%80%AEfdp.apk")
        if path == "/zipped":
            return self.reply(200, gzip.compress(b"[1]" * 100_000), "application/json", Content_Encoding="gzip")
        if path == "/gone":
            return self.reply(404, b"no", octets, Content_Disposition='attachment; filename="gone.zip"')
        if path == "/cut.bin":
            self.close_connection = True
            return self.reply(200, body(200_000), octets, Content_Length="900000")
        if path == "/cutchunk.bin":
            self.close_connection = True
            self.reply(200, kind=octets, Content_Length=None, Transfer_Encoding="chunked")
            return self.chunk(body(200_000))
        if path == "/unknown.bin":
            self.reply(200, kind=octets, Content_Length=None, Transfer_Encoding="chunked")
            for _ in range(30):
                self.chunk(body(100_000))
                time.sleep(0.1)
            return self.wfile.write(b"0\r\n\r\n")
        if path == "/here":
            return self.reply(302, Location="/moved.apk")
        if path == "/away":
            return self.reply(302, Location=f"http://localhost:{self.server.server_port}/app.apk")
        if path == "/huge.bin":
            self.close_connection = True
            return self.reply(200, body(1000), octets, Content_Length=str((1 << 30) + 1))
        if path == "/once.bin":
            if not Handler.failed_once:
                Handler.failed_once = True
                self.close_connection = True
                return self.reply(200, body(1000), octets, Content_Length="5000")
            return self.reply(200, body(5000), octets)
        if path == "/slow.apk":
            data = body(BIG)
            self.reply(200, kind=APK, Content_Length=str(BIG))
            try:
                for at in range(0, BIG, 1_000_000):
                    self.wfile.write(data[at:at + 1_000_000])
                    time.sleep(0.08)
            except OSError:
                print("stopped", path, file=sys.stderr, flush=True)
            return None
        return self.reply(404, b"Not here")


class Server(ThreadingHTTPServer):
    def handle_error(self, request, client_address):
        # A download the phone stops resets its connection.
        if not isinstance(sys.exc_info()[1], OSError):
            super().handle_error(request, client_address)


server = Server(("127.0.0.1", 0), Handler)
print(server.server_port, hashlib.sha256(body(BIG)).hexdigest(), flush=True)
server.serve_forever()
