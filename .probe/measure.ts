// [DEBUG-probe] bun measure.ts <server command...>
const proc = Bun.spawn(process.argv.slice(2), { stdout: "pipe", stderr: "inherit", env: { ...process.env, LIBRARY_DIR: process.env.LIB ?? "" } });
let seen = ""; let port = "";
const r = proc.stdout.getReader();
while (!port) { const { value } = await r.read(); seen += new TextDecoder().decode(value); port = seen.match(/localhost:(\d+)/)?.[1] ?? ""; }
const time = async (what: string, run: () => Promise<unknown>) => {
  const t = performance.now(); const got = await run();
  console.log(`${what}: ${(performance.now() - t).toFixed(0)} ms ${got ?? ""}`);
};
const hosts = ["localhost", "127.0.0.1", "[::1]"];
const N = 10;
for (const h of hosts) {
  const url = `http://${h}:${port}/`;
  for (let k = 0; k < 2; k++)
    await time(`fetch x${N} ${h}`, () => Promise.race([
      Promise.all(Array.from({ length: N }, () => fetch(url, { method: "POST", body: "{}", signal: AbortSignal.timeout(20000) }).then((x) => x.text()))).then(() => "", (e) => `failed ${e}`),
    ]));
  await time(`curl x${N} ${h}`, () => Promise.all(Array.from({ length: N }, () => Bun.spawn(["curl", "-gso", "/dev/null", url]).exited)));
}
for (const h of ["127.0.0.1", "::1"]) {
  await time(`curl alone, ${h}`, () => Bun.spawn(["curl", "-gso", "/dev/null", `http://127.0.0.1:${port}/`]).exited);
  // Python closes with a reset at once, without waiting for anything.
  for (const linger of [1, 0]) {
    await Bun.spawn(["python3", "-c", `
import socket,struct
for _ in range(3):
  s=socket.socket(socket.${h === "::1" ? "AF_INET6" : "AF_INET"}); s.connect(("${h}",${port}))
  ${linger ? 's.setsockopt(socket.SOL_SOCKET,socket.SO_LINGER,struct.pack("ii",1,0))' : "pass"}
  s.close()`], { stderr: "inherit" }).exited;
    await time(`curl after 3 ${h} connections closed at once (${linger ? "reset" : "fin"})`, () => Bun.spawn(["curl", "-gso", "/dev/null", `http://127.0.0.1:${port}/`]).exited);
  }
}
proc.kill();
await proc.exited;
process.exit(0);
