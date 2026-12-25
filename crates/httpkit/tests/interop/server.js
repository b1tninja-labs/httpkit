// Node's http server for httpkit's client. Prints the port; ends when stdin does.
'use strict';
const http = require('node:http');

const BIG = 8 * 1024 * 1024;

function pattern(length) {
  const out = Buffer.allocUnsafe(length);
  for (let i = 0; i < length; i++) out[i] = i % 251;
  return out;
}

function handle(request, response) {
  const path = request.url;
  response.setHeader('x-peer-port', request.socket.remotePort);
  // The client refuses some answers and leaves.
  response.on('error', () => {});

  const reply = (status, body = '', fields = {}) => {
    response.writeHead(status, { 'content-length': Buffer.byteLength(body), ...fields });
    response.end(body);
  };
  if (path === '/deny') {
    reply(403, 'denied\n', { connection: 'close' });
    return;
  }
  const pieces = [];
  request.on('data', (piece) => pieces.push(piece));
  request.on('end', () => {
    switch (path) {
      case '/hello':
        reply(200, 'hello');
        break;
      case '/echo':
        reply(200, Buffer.concat(pieces));
        break;
      case '/chunked':
        for (let n = 0; n < 10; n++) response.write(`part${n};`);
        response.end();
        break;
      case '/trailers':
        response.setHeader('trailer', 'x-checksum');
        response.write('trailed');
        response.addTrailers({ 'x-checksum': '1' });
        response.end();
        break;
      case '/big':
        reply(200, pattern(BIG));
        break;
      case '/bigchunked': {
        const whole = pattern(BIG);
        for (let at = 0; at < BIG; at += 65536) response.write(whole.subarray(at, at + 65536));
        response.end();
        break;
      }
      case '/drip': {
        let left = 100;
        const timer = setInterval(() => {
          response.write('.');
          if (--left === 0) response.end();
          if (left === 0 || response.destroyed) clearInterval(timer);
        }, 50);
        break;
      }
      case '/untilclose':
        response.useChunkedEncodingByDefault = false;
        response.writeHead(200, { connection: 'close' });
        response.end('until close');
        break;
      case '/coded':
        response.writeHead(200, { 'transfer-encoding': 'gzip, chunked' });
        response.end('x');
        break;
      case '/many':
        for (let n = 0; n < 100; n++) response.setHeader(`x-many-${n}`, n);
        reply(200);
        break;
      case '/loop':
        reply(302, '', { location: '/loop' });
        break;
      case '/r302':
      case '/r303':
        reply(Number(path.slice(2)), '', { location: '/hello' });
        break;
      case '/r307':
      case '/r308':
        reply(Number(path.slice(2)), '', { location: '/echo' });
        break;
      case '/status204':
        response.writeHead(204);
        response.end();
        break;
      case '/status304':
        response.writeHead(304, { etag: '"x"' });
        response.end();
        break;
      case '/close':
        reply(200, 'bye', { connection: 'close' });
        break;
      default:
        reply(404, 'no\n');
    }
  });
}

const server = http.createServer(handle);
server.on('checkContinue', (request, response) => {
  if (request.url !== '/deny') response.writeContinue();
  handle(request, response);
});
server.listen(0, '127.0.0.1', () => console.log(server.address().port));
process.stdin.on('end', () => process.exit(0));
process.stdin.resume();
