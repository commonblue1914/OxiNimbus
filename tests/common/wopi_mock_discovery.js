#!/usr/bin/env node
// Two mock Office editors for the Hurl suite. No editor runs: a scenario
// plays the editor itself and only asserts on OxiNimbus's own answers.
//
//   GET  /discovery.xml         "plain": no signing key, txt and docx
//   GET  /signed/hosting/discovery
//                               "signed": publishes a WOPI proof key;
//                               txt, odt, docx, and doc by conversion
//   POST /signed/cool/convert-to/pdf
//                               the "signed" editor's PDF converter, as
//                               Collabora has one: always the same two
//                               pages, or a picture of a lock (with 200,
//                               as Collabora answers) when the document
//                               says LOCKED
//   POST /sign                  the signature the "signed" editor puts on
//                               a request (Hurl has no RSA of its own)
//   POST /token-before-upgrade  an access token as OxiNimbus made them
//                               before it knew several editors
//
// The `urlsrc` addresses point at hosts that do not exist and differ from
// this server's own on purpose: only `urlsrc` is where the browser goes.
//
// Node stdlib only. Started and reaped by `tests/api/run.sh` and
// `tests/multitenant/run.sh`; the port comes from `WOPI_MOCK_PORT`
// (default 9100).

'use strict';

const crypto = require('crypto');
const fs = require('fs');
const http = require('http');
const path = require('path');

const newKey = () => crypto.generateKeyPairSync('rsa', { modulusLength: 2048 }).privateKey;
/** `current` and `old` are published, `foreign` is somebody else's. */
const keys = { current: newKey(), old: newKey(), foreign: newKey() };

function published(key) {
  const { n, e } = crypto.createPublicKey(key).export({ format: 'jwk' });
  const base64 = (part) => Buffer.from(part, 'base64url').toString('base64');
  return { modulus: base64(n), exponent: base64(e) };
}

function discovery(apps, proofKey) {
  return `<?xml version="1.0" encoding="utf-8"?>
<wopi-discovery>
  <net-zone name="external-http">
${apps}
  </net-zone>
  ${proofKey}
</wopi-discovery>
`;
}

const PLAIN = discovery(
  `    <app name="text/plain" favIconUrl="http://mock-editor.invalid/favicon.ico">
      <action name="edit" ext="txt" urlsrc="http://mock-editor.invalid/edit?"/>
      <action name="view" ext="txt" urlsrc="http://mock-editor.invalid/view?"/>
    </app>
    <app name="application/vnd.openxmlformats-officedocument.wordprocessingml.document">
      <action name="edit" ext="docx" urlsrc="http://mock-editor.invalid/edit?"/>
      <action name="view" ext="docx" urlsrc="http://mock-editor.invalid/view?"/>
    </app>`,
  '<proof-key oldvalue="" oldmodulus="" oldexponent="" value="" modulus="" exponent=""/>',
);

const now = published(keys.current);
const old = published(keys.old);
const SIGNED = discovery(
  `    <app name="Word">
      <action name="edit" ext="txt" urlsrc="http://signed-editor.invalid/word?"/>
      <action name="edit" ext="odt" urlsrc="http://signed-editor.invalid/word?"/>
      <action name="edit" ext="docx" urlsrc="http://signed-editor.invalid/word?"/>
      <action name="view" ext="docx" urlsrc="http://signed-editor.invalid/word-view?"/>
      <action name="convert" ext="doc" targetext="docx" urlsrc="http://signed-editor.invalid/convert?"/>
    </app>`,
  `<proof-key oldvalue="" oldmodulus="${old.modulus}" oldexponent="${old.exponent}"
             value="" modulus="${now.modulus}" exponent="${now.exponent}"/>`,
);

/**
 * What an editor sends with a request: `editor_url` as `/api/wopi/editor-url`
 * gave it (it names the file's address), `suffix` ("" or "/contents") and
 * the token. `key` and `age_seconds` make it wrong on purpose.
 */
function sign({ editor_url, suffix = '', token, key = 'current', age_seconds = 0 }) {
  const params = new URL(editor_url).searchParams;
  const src = [...params].find(([name]) => name.toLowerCase() === 'wopisrc')[1];
  const url = `${src}${suffix}?access_token=${token}`.toUpperCase();
  // .NET ticks: more than a JavaScript number holds exactly.
  const ticks = BigInt(Date.now() - age_seconds * 1000) * 10000n + 621355968000000000n;
  const part = (bytes) => {
    const length = Buffer.alloc(4);
    length.writeUInt32BE(bytes.length);
    return Buffer.concat([length, bytes]);
  };
  const time = Buffer.alloc(8);
  time.writeBigInt64BE(ticks);
  const message = Buffer.concat([part(Buffer.from(token)), part(Buffer.from(url)), part(time)]);
  const proof = crypto.sign('sha256', message, keys[key]).toString('base64');
  return { proof, timestamp: ticks.toString() };
}

/**
 * `secret` is OXICLOUD_WOPI_SECRET of tests/common/server.env, which is
 * fixed for this. No `editor` in it, that is the whole difference.
 */
function tokenBeforeUpgrade({ secret, user_id, file_id, username }) {
  const base64 = (part) => Buffer.from(JSON.stringify(part)).toString('base64url');
  const iat = Math.floor(Date.now() / 1000);
  const claims = { sub: user_id, file_id, can_write: true, scope: 'wopi', username, iat, exp: iat + 3600 };
  const signed = `${base64({ alg: 'HS256', typ: 'JWT' })}.${base64(claims)}`;
  return `${signed}.${crypto.createHmac('sha256', secret).update(signed).digest('base64url')}`;
}

/** What the converter answers to `form`, a request with one file in it. */
function convert(form) {
  // The name must say nothing about the file: Collabora prints it on the
  // pages of a spreadsheet, and the PDF is kept for equal content.
  if (!/name="data"; filename="document\.[a-z]+"/.test(form)) return null;
  const fixture = form.includes('LOCKED') ? 'blue-image.png' : 'secure-view-2p.pdf';
  return fs.readFileSync(path.join(__dirname, '../fixtures', fixture));
}

const DOCUMENTS = { '/discovery.xml': PLAIN, '/signed/hosting/discovery': SIGNED };
const port = Number(process.env.WOPI_MOCK_PORT || 9100);

const server = http.createServer((req, res) => {
  const send = (status, type, body) => {
    res.writeHead(status, { 'Content-Type': type, 'Content-Length': Buffer.byteLength(body) });
    res.end(body);
  };
  if (req.method === 'GET' && DOCUMENTS[req.url]) {
    send(200, 'application/xml; charset=utf-8', DOCUMENTS[req.url]);
    return;
  }
  const whole = (then) => {
    const chunks = [];
    req.on('data', (chunk) => chunks.push(chunk));
    req.on('end', () => {
      try {
        then(Buffer.concat(chunks).toString('latin1'));
      } catch (error) {
        send(400, 'text/plain', String(error));
      }
    });
  };
  if (req.method === 'POST' && req.url === '/sign') {
    whole((body) => send(200, 'application/json', JSON.stringify(sign(JSON.parse(body)))));
    return;
  }
  if (req.method === 'POST' && req.url === '/token-before-upgrade') {
    whole((body) => {
      const token = tokenBeforeUpgrade(JSON.parse(body));
      send(200, 'application/json', JSON.stringify({ token }));
    });
    return;
  }
  if (req.method === 'POST' && req.url === '/signed/cool/convert-to/pdf') {
    whole((body) => {
      const pdf = convert(body);
      send(pdf ? 200 : 400, 'application/octet-stream', pdf ?? '');
    });
    return;
  }
  send(404, 'text/plain', '');
});

// SIGTERM from `kill` in run.sh cleanup — exit quietly so the test
// runner's tail-of-log stays clean.
for (const sig of ['SIGTERM', 'SIGINT']) {
  process.on(sig, () => server.close(() => process.exit(0)));
}

server.listen(port, '127.0.0.1', () => {
  console.log(`wopi-mock-discovery listening on 127.0.0.1:${port}`);
});
