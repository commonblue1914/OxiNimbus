#!/usr/bin/env node
// A recording pass-through for tests/ocm/run.sh.
//
//   node tap.mjs <record.jsonl> <name>=<listen host:port>=<upstream host:port> ...
//
// Sits between Caddy and each server and writes one JSON line per
// exchange: who was asked what, with which headers and body, and what was
// answered. It is how the run knows exactly what OpenCloud sent to
// OxiNimbus and the reverse, and it is where the run reads the secret of a
// share OxiNimbus sent (which otherwise exists only inside the two
// servers), the way a partner's server would hold it.
//
// It changes nothing: method, address, header lines (order, case,
// repeats) and body bytes are passed on as they came. Bodies are kept up
// to 256 KiB per direction in the record; longer ones are cut there and
// still passed on whole.
//
// Test rig only: the record holds share secrets and passwords of made-up
// accounts in clear. Never point it at a real server.
import fs from 'node:fs';
import http from 'node:http';
import zlib from 'node:zlib';

process.title = 'ocm-interop-tap';

const CAP = 256 * 1024;
const [recordPath, ...pairs] = process.argv.slice(2);
if (!recordPath || pairs.length === 0) {
	console.error('usage: tap.mjs <record.jsonl> <name>=<listen>=<upstream> ...');
	process.exit(2);
}
const record = fs.createWriteStream(recordPath, { flags: 'a' });
const agent = new http.Agent({ keepAlive: true });
let seq = 0;

function hostPort(text) {
	const at = text.lastIndexOf(':');
	return { host: text.slice(0, at), port: Number(text.slice(at + 1)) };
}

const DECODERS = {
	gzip: zlib.gunzipSync,
	deflate: zlib.inflateSync,
	br: zlib.brotliDecompressSync,
	zstd: zlib.zstdDecompressSync
};

// A body as text when it is text, else base64, so the record stays JSON.
// A compressed body is recorded decoded (`encoding` says what it was on
// the wire, `bytes` how long); it was passed on as it came.
function body(chunks, size, headers = []) {
	let all = Buffer.concat(chunks);
	const out = { bytes: size };
	if (size > all.length) out.cut_at = all.length;
	const encoding = headers.find(([name]) => name.toLowerCase() === 'content-encoding')?.[1];
	const decode = DECODERS[encoding?.trim().toLowerCase()];
	if (decode && !out.cut_at && all.length > 0) {
		try {
			all = decode(all);
			out.encoding = encoding;
		} catch {
			// Recorded as it came.
		}
	}
	const text = all.toString('utf8');
	if (Buffer.from(text, 'utf8').equals(all)) out.text = text;
	else out.base64 = all.toString('base64');
	return out;
}

function pairsOf(raw) {
	const out = [];
	for (let i = 0; i + 1 < raw.length; i += 2) out.push([raw[i], raw[i + 1]]);
	return out;
}

function keep(chunks, kept, chunk) {
	if (kept < CAP) chunks.push(chunk.subarray(0, CAP - kept));
	return kept + Math.min(chunk.length, Math.max(CAP - kept, 0));
}

for (const pair of pairs) {
	const [name, listen, upstream] = pair.split('=');
	const from = hostPort(listen);
	const to = hostPort(upstream);
	const server = http.createServer((req, res) => {
		const entry = {
			seq: ++seq,
			at: new Date().toISOString(),
			to: name,
			method: req.method,
			url: req.url,
			request_headers: pairsOf(req.rawHeaders)
		};
		const sent = [];
		let sentKept = 0;
		let sentSize = 0;
		const got = [];
		let gotKept = 0;
		let gotSize = 0;
		const started = Date.now();
		let written = false;
		const write = (extra) => {
			if (written) return;
			written = true;
			entry.request_body = body(sent, sentSize, entry.request_headers);
			entry.ms = Date.now() - started;
			record.write(JSON.stringify({ ...entry, ...extra }) + '\n');
		};

		const up = http.request({
			host: to.host,
			port: to.port,
			method: req.method,
			path: req.url,
			headers: req.rawHeaders,
			setHost: false,
			agent
		});
		req.on('data', (chunk) => {
			sentSize += chunk.length;
			sentKept = keep(sent, sentKept, chunk);
		});
		req.pipe(up);
		up.on('response', (answer) => {
			res.writeHead(answer.statusCode, answer.statusMessage, answer.rawHeaders);
			answer.on('data', (chunk) => {
				gotSize += chunk.length;
				gotKept = keep(got, gotKept, chunk);
			});
			answer.pipe(res);
			answer.on('end', () => {
				const headers = pairsOf(answer.rawHeaders);
				write({
					status: answer.statusCode,
					response_headers: headers,
					response_body: body(got, gotSize, headers)
				});
			});
			answer.on('error', (error) => write({ status: answer.statusCode, error: String(error) }));
		});
		up.on('error', (error) => {
			write({ status: 0, error: String(error) });
			if (!res.headersSent) res.writeHead(502, { 'Content-Type': 'text/plain' });
			res.end('ocm-interop-tap: upstream not reachable\n');
		});
		req.on('aborted', () => up.destroy());
	});
	server.on('clientError', (_error, socket) => socket.destroy());
	// A WebDAV transfer may be long and quiet; the servers have their own limits.
	server.requestTimeout = 0;
	server.headersTimeout = 0;
	server.keepAliveTimeout = 60_000;
	server.listen(from.port, from.host);
}

for (const signal of ['SIGTERM', 'SIGINT']) {
	process.on(signal, () => record.end(() => process.exit(0)));
}
