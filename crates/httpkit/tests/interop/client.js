// Node's http client and fetch (undici) against httpkit's server.
// Usage: node client.js http://127.0.0.1:PORT
'use strict';
const http = require('node:http');

const base = process.argv[2];
const BIG = 8 * 1024 * 1024;
const PARTS = Array.from({ length: 10 }, (_, n) => `part${n};`).join('');

function pattern(length) {
  const out = Buffer.allocUnsafe(length);
  for (let i = 0; i < length; i++) out[i] = i % 251;
  return out;
}

function check(condition, what) {
  if (!condition) throw new Error(`check failed: ${what}`);
}

function ok(name) {
  console.log('ok', name);
}

// `write` sends the content; without it the request has none.
function call(agent, method, path, headers = {}, write) {
  return new Promise((resolve, reject) => {
    const request = http.request(base + path, { agent, method, headers, timeout: 30000 });
    let continued = false;
    request.on('continue', () => {
      continued = true;
    });
    request.on('response', (response) => {
      const pieces = [];
      response.on('data', (piece) => pieces.push(piece));
      response.on('error', reject);
      response.on('end', () => {
        const { statusCode: status, headers: fields } = response;
        resolve({ status, fields, body: Buffer.concat(pieces), continued });
      });
    });
    request.on('error', reject);
    request.on('timeout', () => request.destroy(new Error('time-out')));
    if (write) write(request);
    else request.end();
  });
}

const sized = (content) => [{ 'content-length': content.length }, (r) => r.end(content)];

async function main() {
  const agent = new http.Agent({ keepAlive: true, maxSockets: 1 });
  let response = await call(agent, 'GET', '/hello');
  check(response.status === 200 && `${response.body}` === 'hello', 'hello');
  const first = response.fields['x-conn'];
  ok('hello');

  const again = async (...args) => {
    const answer = await call(agent, ...args);
    check(answer.fields['x-conn'] === first, `a new connection for ${args[1]}`);
    return answer;
  };
  response = await again('HEAD', '/hello');
  check(response.fields['content-length'] === '5' && response.body.length === 0, 'HEAD');
  ok('head');
  response = await again('GET', '/hello');
  check(`${response.body}` === 'hello', 'reuse');
  ok('reuse');
  response = await again('GET', '/chunked');
  check(response.fields['transfer-encoding'] === 'chunked', 'framing');
  check(`${response.body}` === PARTS, 'chunked');
  ok('chunked');
  for (const path of ['/big', '/bigchunked']) {
    response = await again('GET', path);
    check(response.body.equals(pattern(BIG)), `${path} ${response.body.length}`);
    ok(path.slice(1));
  }
  const upload = pattern(4 * 1024 * 1024);
  response = await again('POST', '/echo', ...sized(upload));
  check(response.body.equals(upload), 'upload');
  ok('upload');
  const chunkedHead = { 'transfer-encoding': 'chunked', trailer: 'x-checksum' };
  response = await again('POST', '/echo', chunkedHead, (request) => {
    for (let at = 0; at < upload.length; at += 100000) {
      request.write(upload.subarray(at, at + 100000));
    }
    request.addTrailers({ 'x-checksum': '1' });
    request.end();
  });
  check(response.fields['x-chunked'] === '1' && response.body.equals(upload), 'chunked upload');
  check(response.fields['x-trailers'] === '1', 'request trailers');
  ok('chunked-upload');
  const expecting = { expect: '100-continue', 'content-length': upload.length };
  response = await again('POST', '/echo', expecting, (request) => {
    // Content only after the 100.
    request.on('continue', () => request.end(upload));
    request.flushHeaders();
  });
  check(response.continued && response.fields['x-expect'] === '1', 'continue');
  check(response.body.equals(upload), 'expect body');
  ok('expect');

  for (const [path, body, expected] of [
    ['/r302', undefined, 'hello'],
    ['/r302', 'gone', 'hello'],
    ['/r303', 'gone', 'hello'],
    ['/r307', 'kept', 'kept'],
    ['/r308', 'kept', 'kept'],
  ]) {
    const answer = await fetch(base + path, { method: body ? 'POST' : 'GET', body });
    check((await answer.text()) === expected && answer.redirected, path);
  }
  ok('redirects');

  for (const [path, status] of [['/status204', 204], ['/status304', 304], ['/nosuch', 404]]) {
    response = await again('GET', path);
    check(response.status === status, `${path} ${response.status}`);
  }
  ok('status');

  const refused = (path, headers) =>
    call(false, 'POST', path, headers, (request) => {
      request.on('continue', () => request.destroy(new Error('100 Continue for a refusal')));
      request.flushHeaders();
    });
  const expect = (length) => ({ expect: '100-continue', 'content-length': length });
  response = await refused('/deny', expect(1000));
  check(response.status === 403 && !response.continued, `deny ${response.status}`);
  ok('refuse-deny');
  response = await refused('/echo', expect(BIG + 1));
  check(response.status === 413 && response.fields.connection === 'close', 'too large');
  ok('refuse-413');
  response = await call(false, 'GET', '/hello', { expect: '200-ok' });
  check(response.status === 417, `expectation ${response.status}`);
  ok('refuse-417');
  agent.destroy();
}

// No `process.exit` on success: with `fetch` sockets still closing, Node on Windows aborts on a
// libuv assertion.
main().then(
  () => {},
  (error) => {
    console.error(error);
    process.exit(1);
  },
);
