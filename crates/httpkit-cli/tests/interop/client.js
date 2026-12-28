// Node's http module and fetch against `httpkit serve`. Usage: node client.js BASE FIXTURE_DIR

const http = require("node:http");
const fs = require("node:fs");
const path = require("node:path");

const base = new URL(process.argv[2]);
const fixture = process.argv[3];
const inside = Buffer.from("inside-content-0123456789");
const big = Buffer.from(Uint8Array.from({ length: 1024 * 1024 }, (_, i) => i % 251));
const modified = "Thu, 02 Jan 2020 03:04:05 GMT";
const earlier = "Wed, 01 Jan 2020 00:00:00 GMT";
const allow = "GET, HEAD, OPTIONS";
const marker = "OUTSIDE-THE-ROOT";
const agent = new http.Agent({ keepAlive: true, maxSockets: 1 });

function check(condition, what = "") {
  if (!condition) throw new Error("check failed: " + what);
}

const ok = (name) => console.log("ok " + name);

function call(target, { method = "GET", headers = {}, body } = {}) {
  return new Promise((resolve, reject) => {
    const options = { host: base.hostname, port: base.port, path: target, method, headers, agent };
    const request = http.request(options, (response) => {
      const pieces = [];
      response.on("data", (piece) => pieces.push(piece));
      response.on("end", () => {
        const content = Buffer.concat(pieces);
        check(!content.includes(marker), "the marker came back for " + target);
        resolve({ status: response.statusCode, fields: response.headers, content });
      });
      response.on("error", reject);
    });
    request.setTimeout(60000, () => request.destroy(new Error("no answer to " + target)));
    request.on("error", reject);
    request.end(body);
  });
}

async function main() {
  let r = await call("/inside.txt");
  check(r.status === 200 && r.content.equals(inside), "get");
  check(r.fields["content-length"] === "25" && r.fields["accept-ranges"] === "bytes", "fields");
  check(r.fields["last-modified"] === modified && r.fields.date, "dates");
  const etag = r.fields.etag;
  check(etag.startsWith('W/"'), etag);
  ok("get");
  r = await call("/inside.txt", { method: "HEAD" });
  check(r.status === 200 && r.content.length === 0 && r.fields.etag === etag, "HEAD");
  check(r.fields["content-length"] === "25", "HEAD length");
  ok("head");
  r = await call("/sub/nested.txt");
  check(r.status === 200 && r.content.toString() === "nested", "nested");
  ok("nested");
  for (const target of ["/nosuch", "/", "/sub", "/sub/"]) {
    r = await call(target);
    check(r.status === 404 && r.fields.connection !== "close", target);
  }
  ok("not-found");
  for (const [target, expected] of [["/a%20b.txt", "spaced"], ["/empty", ""], ["/inside.txt?q=../..", inside.toString()]]) {
    r = await call(target);
    check(r.status === 200 && r.content.toString() === expected, target);
  }
  ok("names");

  for (const [name, value, from, to, range] of [
    ["range", "bytes=7-13", 7, 14, "bytes 7-13/25"],
    ["suffix", "bytes=-5", 20, 25, "bytes 20-24/25"],
    ["open-range", "bytes=20-", 20, 25, "bytes 20-24/25"],
  ]) {
    r = await call("/inside.txt", { headers: { Range: value } });
    check(r.status === 206 && r.content.equals(inside.subarray(from, to)), name);
    check(r.fields["content-range"] === range, name);
    ok(name);
  }
  r = await call("/inside.txt", { headers: { Range: "bytes=0-1,3-4" } });
  check(r.status === 200 && r.content.equals(inside), "multi-range");
  ok("multi-range");
  const first = await call("/big.bin", { headers: { Range: "bytes=0-99999" } });
  r = await call("/big.bin", { headers: { Range: `bytes=${first.content.length}-` } });
  check(r.status === 206 && Buffer.concat([first.content, r.content]).equals(big), "resume");
  ok("resume");
  for (const value of ["bytes=25-", "bytes=1000-2000", "bytes=-0"]) {
    r = await call("/inside.txt", { headers: { Range: value } });
    check(r.status === 416 && r.fields["content-range"] === "bytes */25", value);
  }
  ok("unsatisfiable");

  for (const method of ["GET", "HEAD"]) {
    r = await call("/inside.txt", { method, headers: { "If-None-Match": etag } });
    check(r.status === 304 && r.content.length === 0 && r.fields.etag === etag, "304");
  }
  r = await call("/inside.txt", { headers: { "If-None-Match": '"other"' } });
  check(r.status === 200 && r.content.equals(inside), "other tag");
  ok("if-none-match");
  r = await call("/inside.txt", { headers: { "If-Modified-Since": modified } });
  check(r.status === 304 && r.content.length === 0, "not modified");
  r = await call("/inside.txt", { headers: { "If-Modified-Since": earlier } });
  check(r.status === 200 && r.content.equals(inside), "modified");
  ok("if-modified-since");
  // The validators are weak, so `If-Range` never holds (RFC 9110 section 13.1.5).
  for (const validator of [etag, modified]) {
    r = await call("/inside.txt", { headers: { Range: "bytes=7-", "If-Range": validator } });
    check(r.status === 200 && r.content.equals(inside), "If-Range " + validator);
  }
  ok("if-range");
  for (const headers of [{ "If-Match": etag }, { "If-Unmodified-Since": earlier }]) {
    r = await call("/inside.txt", { headers });
    check(r.status === 412, "412");
  }
  ok("preconditions");

  for (const target of ["*", "/inside.txt", "/nosuch"]) {
    r = await call(target, { method: "OPTIONS" });
    check(r.status === 200 && r.content.length === 0 && r.fields.allow === allow, "OPTIONS " + target);
  }
  ok("options");
  for (const [method, status] of [["POST", 405], ["PUT", 405], ["DELETE", 405], ["PATCH", 405], ["PROPFIND", 501]]) {
    r = await call("/inside.txt", { method });
    check(r.status === status && r.fields.connection === "close", method);
    check(status !== 405 || r.fields.allow === allow, method);
  }
  r = await call("/inside.txt", { method: "POST", body: "x".repeat(100) });
  check(r.status === 405, "POST with content");
  ok("methods");

  const list = fs.readFileSync(path.join(fixture, "hostile.txt"), "utf8");
  for (const line of list.split("\n").filter(Boolean)) {
    const space = line.indexOf(" ");
    const target = line.slice(space + 1);
    r = await call(target);
    check(r.status === Number(line.slice(0, space)), `${target}: ${r.status}`);
  }
  ok("hostile");
  r = await call("/inside.txt");
  check(r.status === 200 && r.content.equals(inside), "still serving");
  ok("still-serving");

  // fetch (undici) resolves dot segments and backslashes itself before it sends.
  for (const target of ["/../marker.txt", "/%2e%2e/marker.txt", "/..%2fmarker.txt", "/sub/..\\..\\marker.txt", "/out/marker.txt"]) {
    const answer = await fetch(base.origin + target);
    const content = await answer.text();
    check([400, 404].includes(answer.status) && !content.includes(marker), target);
  }
  let answer = await fetch(base.origin + "/inside.txt", { headers: { "If-None-Match": etag } });
  check(answer.status === 304, "fetch 304: " + answer.status);
  answer = await fetch(base.origin + "/inside.txt", { headers: { Range: "bytes=7-13" } });
  check(answer.status === 206 && (await answer.text()) === "content", "fetch range");
  ok("fetch");
  agent.destroy();
}

main().catch((error) => {
  console.error(error);
  process.exit(1);
});
