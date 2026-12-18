#!/usr/bin/env python3
"""Compare browser-automation with Playwright CLI and agent-browser on one machine.

    python3 bench/bench.py --ba <browser-automation> --ab <agent-browser> --pw <playwright-cli>
    python3 bench/bench.py --runs 10 --headed ...     # also run the others headed

Every tool opens the same local page (bench/page.html, served on 127.0.0.1, so the
network is out) and prints its text. Each tool runs in its own throwaway home and
profile under a temporary folder: your own Chrome profile is never touched.

Measured per tool, median of --runs:
  cold   nothing running (no browser, no daemon) -> the page's text printed
  warm   browser (and daemon, if any) already up -> navigate + print text
  read   page already open -> one "print the text" command
  rss    resident memory of the tool's own processes left running between
         commands (a daemon, a broker), the browser excluded
  disk   what the tool installs, the browser excluded (see bench/README.md)

Standard library only. Needs python3 >= 3.8 and ps (macOS, Linux).
"""
import argparse, http.server, json, os, platform, shutil, signal, socketserver, statistics
import subprocess, sys, tempfile, threading, time
from functools import partial

HERE = os.path.dirname(os.path.abspath(__file__))
NEEDLE = "quick brown fox"


def serve():
    class Quiet(http.server.SimpleHTTPRequestHandler):
        def log_message(self, *a):
            pass
    handler = partial(Quiet, directory=HERE)
    httpd = socketserver.TCPServer(("127.0.0.1", 0), handler)
    threading.Thread(target=httpd.serve_forever, daemon=True).start()
    return httpd, f"http://127.0.0.1:{httpd.server_address[1]}/page.html"


def run(cmd, env, cwd, expect=None, timeout=90):
    p = subprocess.run(cmd, env=env, cwd=cwd, capture_output=True, text=True, timeout=timeout)
    if p.returncode != 0 or (expect and expect not in p.stdout):
        raise RuntimeError(f"{' '.join(cmd)} -> exit {p.returncode}\n{p.stdout[-800:]}\n{p.stderr[-800:]}")
    return p.stdout


STEPS = []  # per-step times of the last timed() call, for the JSON


def timed(steps):
    STEPS.clear()
    t = time.perf_counter()
    for s in steps:
        u = time.perf_counter()
        s()
        STEPS.append(round((time.perf_counter() - u) * 1000))
    return (time.perf_counter() - t) * 1000


def procs():
    out = subprocess.run(["ps", "-axo", "pid=,rss=,command="], capture_output=True, text=True).stdout
    for line in out.splitlines():
        pid, rss, cmd = line.strip().split(None, 2)
        yield int(pid), int(rss), cmd


BROWSER_MARKS = ("Google Chrome", "Chromium", "chrome-headless", "chrome_crashpad", "Chrome Helper", "/chrome ")


def tool_rss_kb(marks):
    """RSS of processes whose command line names the tool (binary path or its
    throwaway folder), browsers excluded."""
    total, seen = 0, []
    for pid, rss, cmd in procs():
        exe = cmd.split(" -", 1)[0]  # the program, not its arguments (a broker names Chrome in its own)
        if pid == os.getpid() or any(b in exe for b in BROWSER_MARKS):
            continue
        if any(m in cmd for m in marks):
            total += rss
            seen.append(cmd[:120])
    return total, seen


def kill_matching(marks, grace=10):
    """SIGTERM first, so a browser shuts down cleanly (a killed Chrome makes the next start on
    the same profile slower, recovering), then SIGKILL whatever is left after `grace` seconds."""
    mine = lambda: [pid for pid, _, cmd in procs() if pid != os.getpid() and any(m in cmd for m in marks)]
    for sig in (signal.SIGTERM, signal.SIGKILL):
        pids = mine()
        for pid in pids:
            try:
                os.kill(pid, sig)
            except ProcessLookupError:
                pass
        end = time.time() + grace
        while pids and time.time() < end:
            time.sleep(0.2)
            pids = mine()
        if not pids:
            return


class Tool:
    def __init__(self, name, binary, root, headed=False):
        self.name, self.bin, self.root, self.headed = name, binary, root, headed
        # each tool on its own defaults: nothing from the caller's environment that picks a browser
        self.env = {k: v for k, v in os.environ.items()
                    if not k.startswith(("BROWSER_AUTOMATION_", "BAC_", "AGENT_BROWSER_", "PLAYWRIGHT"))
                    and k != "CHROME"}
        self.marks = [root, binary]


class BrowserAutomation(Tool):
    def __init__(self, binary, root, headed=True):
        super().__init__("browser-automation", binary, root, True)
        self.env.update(BROWSER_AUTOMATION_HOME=os.path.join(root, "home"),
                        BROWSER_AUTOMATION_PROFILE=os.path.join(root, "profile"))

    def c(self, *a, expect=None):
        return lambda: run([self.bin, *a], self.env, self.root, expect)

    def cold(self, url):  # start Chrome, open, read
        return [self.c("launch"), self.c("goto", "-s", "b", url), self.c("read", "-s", "b", expect=NEEDLE)]

    def warm(self, url):
        return [self.c("goto", "-s", "b", url), self.c("read", "-s", "b", expect=NEEDLE)]

    def read(self):
        return [self.c("read", "-s", "b", expect=NEEDLE)]

    def stop(self):
        kill_matching([self.root])


class AgentBrowser(Tool):
    def __init__(self, binary, root, headed=False):
        super().__init__("agent-browser" + (" --headed" if headed else ""), binary, root, headed)
        self.env.update(HOME=root, AGENT_BROWSER_NO_VERSION_CHECK="1")
        if headed:
            self.env["AGENT_BROWSER_HEADED"] = "1"

    def c(self, *a, expect=None):
        return lambda: run([self.bin, *a], self.env, self.root, expect)

    def cold(self, url):
        return [self.c("open", url), self.c("get", "text", "body", expect=NEEDLE)]

    def warm(self, url):
        return self.cold(url)

    def read(self):
        return [self.c("get", "text", "body", expect=NEEDLE)]

    def stop(self):
        try:
            run([self.bin, "close", "--all"], self.env, self.root)
        except Exception:
            pass
        kill_matching([self.root, self.bin])


class PlaywrightCli(Tool):
    def __init__(self, binary, root, headed=False):
        super().__init__("playwright-cli" + (" --headed" if headed else ""), binary, root, headed)
        self.env.update(HOME=root)
        # its node_modules, so the daemon (node .../playwright-core/.../cliDaemon.js) counts
        self.modules = node_modules_of(binary)
        self.marks.append(self.modules)

    def c(self, *a, expect=None):
        return lambda: run([self.bin, *a], self.env, self.root, expect)

    def cold(self, url):
        o = ["open", url] + (["--headed"] if self.headed else [])
        return [self.c(*o), self.c("eval", "document.body.innerText", "--raw", expect=NEEDLE)]

    def warm(self, url):
        return [self.c("goto", url), self.c("eval", "document.body.innerText", "--raw", expect=NEEDLE)]

    def read(self):
        return [self.c("eval", "document.body.innerText", "--raw", expect=NEEDLE)]

    def stop(self):
        for a in ("close-all", "kill-all"):
            try:
                run([self.bin, a], self.env, self.root)
            except Exception:
                pass
        kill_matching([self.root])


def node_modules_of(binary):
    p = os.path.realpath(binary)
    i = p.rfind("/node_modules/")
    return p[: i + len("/node_modules")] if i >= 0 else os.path.dirname(p)


def du_mb(path):
    if os.path.isfile(path):
        return round(os.path.getsize(path) / 1e6, 2)
    total = 0
    for d, _, files in os.walk(path):
        for f in files:
            fp = os.path.join(d, f)
            if not os.path.islink(fp):
                total += os.path.getsize(fp)
    return round(total / 1e6, 2)


def disk(tool):
    """What the tool puts on disk, browser excluded. Playwright CLI also needs Node."""
    if isinstance(tool, PlaywrightCli):
        node = shutil.which("node")
        need = None
        if node:
            node = os.path.realpath(node)
            # a Homebrew node is a small launcher; the runtime is lib/libnode.*.dylib beside it
            libdir = os.path.join(os.path.dirname(os.path.dirname(node)), "lib")
            libs = [os.path.join(libdir, f) for f in os.listdir(libdir) if f.startswith("libnode")] \
                if os.path.isdir(libdir) else []
            need = round(du_mb(node) + sum(du_mb(l) for l in libs), 2)
        return dict(disk_mb=du_mb(tool.modules), needs_mb=need, needs="node")
    return dict(disk_mb=du_mb(tool.bin), needs_mb=0, needs=None)


def median(xs):
    return round(statistics.median(xs)) if xs else None


def bench(tool, base_url, runs):
    """A failed or timed-out command is counted, not timed, and the run goes on: the table
    says how many of each measure failed rather than hiding them."""
    failures = []

    def attempt(steps, what):
        try:
            return timed(steps)
        except Exception as e:
            failures.append(f"{what}: {str(e).strip().splitlines()[-1][:160]}")
            return None

    tool.stop()
    cold, cold_steps = [], []
    for i in range(runs):
        cold.append(attempt(tool.cold(f"{base_url}?cold={i}"), "cold"))
        cold_steps.append(list(STEPS))
        tool.stop()
    for s in tool.cold(f"{base_url}?setup"):  # bring it up once for the warm runs
        s()
    for s in tool.warm(f"{base_url}?prime"):
        s()
    warm = [attempt(tool.warm(f"{base_url}?warm={i}"), "warm") for i in range(runs)]
    read = [attempt(tool.read(), "read") for _ in range(runs)]
    rss, seen = tool_rss_kb(tool.marks)
    tool.stop()
    ok = lambda xs: [x for x in xs if x is not None]
    return dict(tool=tool.name, headed=tool.headed, **disk(tool),
                cold_ms=median(ok(cold)), warm_ms=median(ok(warm)), read_ms=median(ok(read)),
                rss_mb=round(rss / 1024, 1), resident=seen, failed=len(failures), failures=failures,
                cold_all=[x and round(x) for x in cold], cold_steps=cold_steps, warm_all=[x and round(x) for x in warm],
                read_all=[x and round(x) for x in read])


def version(cmd):
    try:
        return subprocess.run(cmd, capture_output=True, text=True, timeout=30).stdout.strip().splitlines()[-1]
    except Exception as e:
        return f"? ({e})"


def machine():
    m = dict(os=f"{platform.system()} {platform.release()}", arch=platform.machine(), python=platform.python_version(),
             cpus=os.cpu_count(), load_avg_1m=round(os.getloadavg()[0], 1))
    if sys.platform == "darwin":
        q = lambda k: subprocess.run(["sysctl", "-n", k], capture_output=True, text=True).stdout.strip()
        m.update(cpu=q("machdep.cpu.brand_string"), ram_gb=round(int(q("hw.memsize")) / 2**30),
                 macos=subprocess.run(["sw_vers", "-productVersion"], capture_output=True, text=True).stdout.strip())
    return m


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--ba", help="browser-automation executable")
    ap.add_argument("--ab", help="agent-browser executable")
    ap.add_argument("--pw", help="playwright-cli executable (node_modules/.bin/playwright-cli)")
    ap.add_argument("--runs", type=int, default=10)
    ap.add_argument("--headed", action="store_true", help="also run agent-browser and playwright-cli headed")
    ap.add_argument("--json", help="write the results here as JSON")
    a = ap.parse_args()

    tmp = tempfile.mkdtemp(prefix="ba-bench-", dir="/tmp")  # short: macOS caps socket paths at 104 bytes
    httpd, url = serve()
    tools = []
    if a.ba:
        tools.append(BrowserAutomation(os.path.realpath(a.ba), os.path.join(tmp, "ba")))
    if a.ab:
        tools.append(AgentBrowser(os.path.realpath(a.ab), os.path.join(tmp, "ab")))
        if a.headed:
            tools.append(AgentBrowser(os.path.realpath(a.ab), os.path.join(tmp, "abh"), headed=True))
    if a.pw:
        tools.append(PlaywrightCli(os.path.abspath(a.pw), os.path.join(tmp, "pw")))
        if a.headed:
            tools.append(PlaywrightCli(os.path.abspath(a.pw), os.path.join(tmp, "pwh"), headed=True))
    for t in tools:
        os.makedirs(t.root, exist_ok=True)

    versions = {}
    if a.ba: versions["browser-automation"] = version([a.ba, "--version"])
    if a.ab: versions["agent-browser"] = version([a.ab, "--version"])
    if a.pw: versions["playwright-cli"] = version([a.pw, "--version"])
    results = dict(date=time.strftime("%Y-%m-%d %H:%M %Z"), machine=machine(), versions=versions,
                   runs=a.runs, rows=[])
    try:
        for t in tools:
            print(f"… {t.name}", file=sys.stderr, flush=True)
            results["rows"].append(bench(t, url, a.runs))
    finally:
        for t in tools:
            t.stop()
        httpd.shutdown()
        results["machine"]["load_avg_1m_after"] = round(os.getloadavg()[0], 1)
        shutil.rmtree(tmp, ignore_errors=True)

    print(f"\n{results['date']} · {json.dumps(results['machine'])} · median of {a.runs}")
    print(f"versions: {json.dumps(versions)}\n")
    print("| Tool | Browser | On disk | Cold: start → text | Warm: open + read | One read | Resident between commands | Failed |")
    print("|---|---|---|---|---|---|---|---|")
    for r in results["rows"]:
        need = f" + {r['needs']} {r['needs_mb']} MB" if r["needs"] else ""
        print(f"| {r['tool']} | {'headed' if r['headed'] else 'headless'} | {r['disk_mb']} MB{need} | {r['cold_ms']} ms | {r['warm_ms']} ms "
              f"| {r['read_ms']} ms | {r['rss_mb']} MB | {r['failed']} of {3 * a.runs} |")
    if a.json:
        with open(a.json, "w") as f:
            json.dump(results, f, indent=2)


if __name__ == "__main__":
    main()
