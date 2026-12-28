// The steps of the AI connector rig (run.sh). Each is a program people
// use, set up the way docs/config/ai-connector.md says, reading files that
// are there and not getting at those it may not.
//
//   node walk.mjs                     every step
//   node walk.mjs codex local-model   the named steps
import { execFile, spawn } from 'node:child_process';
import fs from 'node:fs';
import http from 'node:http';
import { createRequire } from 'node:module';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const HERE = path.dirname(fileURLToPath(import.meta.url));
const NIMBUS = process.env.NIMBUS ?? 'http://localhost:8187';
const WORK = process.env.WORK ?? '/var/tmp/ai-interop';
const CLIENTS = process.env.CLIENTS ?? path.join(WORK, 'clients');
const PASSWORD = process.env.PASSWORD ?? 'Made-up-pass-2026!';
const MODEL_PORT = process.env.MODEL_PORT ?? '8188';
const MCP = `${NIMBUS}/mcp`;
const PYTHON = path.join(CLIENTS, 'python/bin/python');

const require = createRequire(import.meta.url);
const fromClients = createRequire(path.join(CLIENTS, 'package.json'));
const load = (name) => import(pathToFileURL(fromClients.resolve(name)).href);

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
function check(what, ok, detail = '') {
	if (!ok) throw new Error(`${what}${detail === '' ? '' : `: ${detail}`}`);
}

/** Run one of the installed programs, with nothing of this machine's own
 * settings: its home is in the work directory. */
function run(command, args, { env = {}, open = false, seconds = 60, fails = false } = {}) {
	return new Promise((resolve, reject) => {
		const child = execFile(
			command,
			args,
			{
				cwd: path.join(WORK, 'home'),
				timeout: seconds * 1000,
				maxBuffer: 1 << 26,
				env: {
					PATH: `${path.join(WORK, 'bin')}:${path.join(CLIENTS, 'node_modules/.bin')}:${process.env.PATH}`,
					HOME: path.join(WORK, 'home'),
					CODEX_HOME: path.join(WORK, 'home/codex'),
					NO_PROXY: 'localhost,127.0.0.1',
					no_proxy: 'localhost,127.0.0.1',
					...env
				}
			},
			(error, stdout, stderr) => {
				const out = `${stdout}${stderr}`;
				if (error && !fails) reject(new Error(`${path.basename(command)} ${args.slice(0, 3).join(' ')}: ${out.trim().slice(-600) || error.message}`));
				else resolve({ out, stdout, code: error ? (error.code ?? 1) : 0 });
			}
		);
		if (!open) child.stdin.end();
	});
}

// ---------------------------------------------------------------------------
// The person, their files, their key.

let token;
async function call(method, url, body, as = token) {
	const r = await fetch(NIMBUS + url, {
		method,
		headers: {
			...(as && { authorization: `Bearer ${as}` }),
			...(body !== undefined && { 'content-type': 'application/json' })
		},
		body: body === undefined ? undefined : JSON.stringify(body)
	});
	const text = await r.text();
	check(`${method} ${url}`, r.ok, `${r.status} ${text.slice(0, 200)}`);
	return text && (r.headers.get('content-type') ?? '').includes('json') ? JSON.parse(text) : null;
}
const signIn = async (username) =>
	(await call('POST', '/api/auth/login', { username, password: PASSWORD }, '')).access_token;

async function put(name, text, as = token) {
	const r = await fetch(`${NIMBUS}/webdav/${encodeURI(name)}`, {
		method: 'PUT',
		headers: { authorization: `Bearer ${as}`, 'content-type': 'text/plain' },
		body: text
	});
	check(`upload ${name}`, r.ok, r.status);
}

// What the last line says is not in the piece of text a search shows, so an
// assistant that knows it has read the file.
const HERON = `Project Heron

The launch is on 14 March 2027 in Lisbon. Mira Okafor leads it.
${'The team meets on Mondays, writes down what was decided and sends it round. '.repeat(12)}

Venue: booked under the name Albatross.
`;

let key;
async function people() {
	token = await signIn('alex');
	await call('PUT', '/api/admin/tenant/ai-connector', {
		enabled: true, personal_keys: true, protected_files: 'block', network: 'follow'
	});
	await call('POST', '/api/admin/users', {
		username: 'sam', email: 'sam@example.com', password: PASSWORD, role: 'user'
	}).catch(() => {});
	await put('project-heron.txt', HERON);
	await put('shopping.txt', 'Milk, bread, two lemons.');
	// Somebody else's, which none of the programs may find.
	await put('project-heron-salaries.txt', 'Do not show: 91,000', await signIn('sam'));
	key = (await call('POST', '/api/ai-connector/keys', { name: 'Rig' })).key;
}

const connections = () => call('GET', '/api/ai-connector/connections');

/** What any client must have got from the three tools. */
function checkAnswers({ tools, found, read }) {
	check('tools', ['search', 'fetch', 'list_folder'].every((t) => tools.includes(t)), tools.join());
	check('search finds the file', found.includes('project-heron.txt'), found.slice(0, 200));
	check("search hides somebody else's", !found.includes('salaries'), found.slice(0, 400));
	check('fetch reads it', read.includes('Lisbon'), read.slice(0, 200));
}

/** The three tools through a connected SDK client, whichever version. */
async function useTools(client) {
	const text = (r) => r.content.map((c) => c.text ?? '').join('\n');
	const tools = (await client.listTools()).tools.map((t) => t.name);
	const hit = await client.callTool({ name: 'search', arguments: { query: 'heron' } });
	const id = hit.structuredContent.results[0].id;
	const read = await client.callTool({ name: 'fetch', arguments: { id } });
	const top = await client.callTool({ name: 'list_folder', arguments: {} });
	check('list_folder starts somewhere', top.structuredContent.items.length > 0);
	checkAnswers({ tools, found: text(hit), read: text(read) });
}

// ---------------------------------------------------------------------------
// The browser half of a sign-in: what a person does on our two pages.

let browser;
async function person() {
	if (!browser) {
		const { chromium } = require('playwright');
		browser = await chromium.launch();
	}
	return browser.newContext({ viewport: { width: 1200, height: 900 } });
}

/** Open the address an app sent the browser to, sign in, say yes (or no).
 * Resolves with the address the browser was sent on to. */
async function consent(address, { allow = true, shot } = {}) {
	const context = await person();
	try {
		const page = await context.newPage();
		let back;
		page.on('request', (r) => {
			if (r.isNavigationRequest() && /[?&](code|error)=/.test(r.url())) back ??= r.url();
		});
		await page.goto(address);
		await page.locator('input[autocomplete*="username"]').first().fill('alex');
		const password = page.locator('input[type="password"]').first();
		if (!(await password.isVisible())) await page.keyboard.press('Enter');
		await password.fill(PASSWORD);
		await page.keyboard.press('Enter');
		await page.waitForURL(/\/connect-app\?/, { timeout: 15000 });
		const yes = page.getByRole('button', { name: 'Allow', exact: true });
		await yes.waitFor({ timeout: 15000 });
		if (shot) await page.screenshot({ path: path.join(WORK, `${shot}.png`), fullPage: true });
		const said = await page.locator('main, body').first().innerText();
		if (allow) await yes.click();
		else await page.getByRole('button', { name: /cancel|deny|don.t allow/i }).click();
		for (let i = 0; i < 60 && !back; i++) await sleep(250);
		check('the browser goes back to the app', back, page.url());
		await sleep(500);
		return { back, said };
	} finally {
		await context.close();
	}
}

/** For programs that open the browser themselves: ours writes down where. */
function fakeBrowser() {
	const bin = path.join(WORK, 'bin');
	const wants = path.join(WORK, 'browser-wants');
	fs.mkdirSync(bin, { recursive: true });
	fs.rmSync(wants, { force: true });
	for (const name of ['xdg-open', 'open', 'sensible-browser', 'www-browser']) {
		fs.writeFileSync(path.join(bin, name), `#!/bin/sh\nprintf '%s\\n' "$@" >> '${wants}'\n`, { mode: 0o755 });
	}
	return {
		env: { BROWSER: path.join(bin, 'xdg-open'), DISPLAY: ':0' },
		async address(running) {
			for (let i = 0; i < 120; i++) {
				const url = fs.existsSync(wants) && fs.readFileSync(wants, 'utf8').match(/https?:\S+/)?.[0];
				if (url) return url;
				if (running.done) break;
				await sleep(250);
			}
			throw new Error(`the program never opened a browser: ${running.out ?? ''}`);
		}
	};
}

/** A command line that signs in through the browser and exits. */
async function signInWith(command, args, seconds = 60) {
	const wanted = fakeBrowser();
	const running = { done: false };
	const finished = run(command, args, { env: wanted.env, seconds, open: true }).then(
		(r) => ((running.done = true), r),
		(e) => ((running.done = true), (running.out = e.message), e)
	);
	const asked = await wanted.address(running);
	const { said } = await consent(asked, { shot: `consent-${command === 'script' ? 'claude' : command}` });
	const result = await finished;
	if (result instanceof Error) throw result;
	return { ...result, asked, said };
}

// ---------------------------------------------------------------------------

const steps = [];
const step = (name, what, body) => steps.push({ name, what, run: body });
class Skip extends Error {}

step('typescript', 'the TypeScript SDK, current and previous generation, with a key', async () => {
	const requestInit = { headers: { Authorization: `Bearer ${key}` } };
	const seen = [];
	const use = async (Client, Transport, options) => {
		const client = new Client({ name: 'rig', version: '1' }, options);
		const transport = new Transport(new URL(MCP), { requestInit });
		await client.connect(transport);
		await useTools(client);
		seen.push(client.getNegotiatedProtocolVersion?.() ?? transport.protocolVersion);
		await client.close();
	};
	const now = await load('@modelcontextprotocol/client');
	for (const mode of ['auto', 'legacy']) {
		await use(now.Client, now.StreamableHTTPClientTransport, { versionNegotiation: { mode } });
	}
	const { Client } = await load('@modelcontextprotocol/sdk/client/index.js');
	const { StreamableHTTPClientTransport } = await load('@modelcontextprotocol/sdk/client/streamableHttp.js');
	await use(Client, StreamableHTTPClientTransport);
	return seen.join(', ');
});

step('python', 'the Python SDK, both protocol generations, with a key', async () => {
	const { stdout } = await run(PYTHON, [path.join(HERE, 'ask.py'), 'tools', MCP, key]);
	for (const line of stdout.trim().split('\n')) checkAnswers(JSON.parse(line));
	check('both generations', stdout.trim().split('\n').length === 2, stdout);
});

step('inspector', 'the MCP Inspector finds nothing to complain about', async () => {
	for (const era of ['legacy', 'modern']) {
		const inspect = (...more) =>
			run('mcp-inspector', ['--cli', MCP, '--transport', 'http', '--protocol-era', era,
				'--header', `Authorization: Bearer ${key}`, '--format', 'json', ...more]);
		const { stdout: tools } = await inspect('--method', 'tools/list', '--strict');
		const { stdout: found } = await inspect('--method', 'tools/call', '--tool-name', 'search', '--tool-arg', 'query=heron');
		const id = found.match(/"id":\s*"([0-9a-f-]{36})"/)?.[1];
		check('search gives an id', id, found.slice(0, 300));
		const { stdout: read } = await inspect('--method', 'tools/call', '--tool-name', 'fetch', '--tool-arg', `id=${id}`);
		checkAnswers({ tools: [...tools.matchAll(/"name":\s*"(\w+)"/g)].map((m) => m[1]), found, read });
	}
});

// Checks of the suite that nothing but its own example server can pass:
// they call a tool of that name, or list what we do not have.
const NOT_FOR_US = [
	'sep-2575-server-rejects-undeclared-capability',
	'sep-2575-missing-capability-http-400',
	'sep-2575-http-server-no-independent-requests-on-stream',
	'sep-2575-server-no-log-without-loglevel',
	'sep-2549-prompts-list-caching-hints',
	'sep-2549-resources-list-caching-hints',
	'sep-2549-resources-templates-list-caching-hints'
];

/** Run one scenario of the official suite; what it found wrong. */
async function conformance(args) {
	const { out } = await run('conformance', args, { fails: true });
	const plain = out.replace(/\u001b\[[0-9;]*m/g, '');
	fs.appendFileSync(path.join(WORK, 'conformance.log'), `\n== ${args.join(' ')}\n${plain}`);
	const results = [...plain.matchAll(/\[([\w.-]+) *\] (SUCCESS|FAILURE|WARNING)/g)];
	const passed = results.filter(([, , how]) => how === 'SUCCESS').length;
	check(`${args.join(' ')} ran`, passed > 0, plain.slice(-400));
	return {
		passed,
		wrong: results.filter(([, id, how]) => how !== 'SUCCESS' && !NOT_FOR_US.includes(id)).map(([, id]) => id)
	};
}

step('conformance', 'the official conformance suite, for what a server with its own tools has to do', async () => {
	// The suite has no way to give a key, so it goes through a proxy that
	// adds one.
	const proxy = http.createServer((q, s) => {
		const to = http.request(MCP, {
			method: q.method,
			headers: { ...q.headers, host: new URL(MCP).host, authorization: `Bearer ${key}` }
		}, (r) => { s.writeHead(r.statusCode, r.headers); r.pipe(s); });
		to.on('error', (e) => { s.writeHead(502); s.end(String(e)); });
		q.pipe(to);
	});
	await new Promise((up) => proxy.listen(0, '127.0.0.1', up));
	const url = `http://127.0.0.1:${proxy.address().port}/mcp`;
	// The rest of the suite calls tools, resources and prompts of its
	// example server.
	const wanted = {
		'2026-07-28': ['server-stateless', 'tools-list', 'http-header-validation', 'caching', 'dns-rebinding-protection'],
		'2025-11-25': ['server-initialize', 'ping', 'tools-list', 'dns-rebinding-protection']
	};
	let passed = 0;
	const wrong = [];
	try {
		for (const [version, scenarios] of Object.entries(wanted)) {
			for (const scenario of scenarios) {
				const r = await conformance(['server', '--url', url, '--scenario', scenario, '--spec-version', version]);
				passed += r.passed;
				wrong.push(...r.wrong.map((id) => `${version} ${scenario} ${id}`));
			}
		}
	} finally {
		proxy.close();
	}
	check(`see ${path.join(WORK, 'conformance.log')}`, wrong.length === 0, wrong.join('; '));
	return `${passed} checks passed`;
});

step('sign-in', 'an app signs a person in, renews by itself and gives its access up', async () => {
	const { Client, StreamableHTTPClientTransport, UnauthorizedError } = await load('@modelcontextprotocol/client');
	const app = await new Promise((up) => { const s = http.createServer((q, r) => r.end('back in the app')); s.listen(0, '127.0.0.1', () => up(s)); });
	const kept = {};
	const provider = {
		redirectUrl: `http://127.0.0.1:${app.address().port}/callback`,
		get clientMetadata() {
			return { client_name: 'Rig app', redirect_uris: [this.redirectUrl], grant_types: ['authorization_code', 'refresh_token'], response_types: ['code'], token_endpoint_auth_method: 'none' };
		},
		state: () => 'state-of-the-app',
		clientInformation: () => kept.client,
		saveClientInformation: (c) => { kept.client = c; },
		tokens: () => kept.tokens,
		saveTokens: (t) => { kept.tokens = t; },
		redirectToAuthorization: (url) => { kept.address = url.href; },
		saveCodeVerifier: (v) => { kept.verifier = v; },
		codeVerifier: () => kept.verifier,
		discoveryState: () => kept.discovery,
		saveDiscoveryState: (d) => { kept.discovery = d; }
	};
	const connect = async () => {
		const transport = new StreamableHTTPClientTransport(new URL(MCP), { authProvider: provider });
		const client = new Client({ name: 'rig', version: '1' });
		await client.connect(transport);
		return client;
	};
	try {
		// Refused first, as people do: the app hears "no" and has nothing.
		const first = new StreamableHTTPClientTransport(new URL(MCP), { authProvider: provider });
		const asked = await new Client({ name: 'rig', version: '1' }).connect(first).then(() => null, (e) => e);
		check('the app is told to sign in', asked instanceof UnauthorizedError || kept.address, String(asked));
		const no = await consent(kept.address, { allow: false });
		check('no is no', no.back.includes('error=access_denied'), no.back);

		kept.address = undefined;
		await connect().catch(() => {});
		const { back, said } = await consent(kept.address, { shot: 'consent' });
		check('the page names the app', said.includes('Rig app'), said.slice(0, 300));
		const answer = new URL(back).searchParams;
		check('the state comes back', answer.get('state') === 'state-of-the-app', back);
		const transport = new StreamableHTTPClientTransport(new URL(MCP), { authProvider: provider });
		await transport.finishAuth(answer);
		let client = await connect();
		await useTools(client);
		await client.close();

		// An hour later: the access token has run out, the app renews.
		const before = kept.tokens;
		kept.tokens = { ...before, access_token: 'oxiat_run_out' };
		client = await connect();
		await useTools(client);
		await client.close();
		check('a new pair', kept.tokens.refresh_token !== before.refresh_token);

		const mine = (await connections()).filter((c) => c.name === 'Rig app');
		check('one connection in the list', mine.length === 1 && mine[0].app_host === 'localhost', JSON.stringify(mine));
		const r = await fetch(`${NIMBUS}/oauth/revoke`, { method: 'POST', body: new URLSearchParams({ token: kept.tokens.refresh_token }) });
		check('given up', r.ok, r.status);
		check('and gone', !(await connections()).some((c) => c.name === 'Rig app'));
	} finally {
		app.close();
	}
});

step('claude-code', 'Claude Code connects with a key, and by signing in', async () => {
	for (const name of ['nimbus-key', 'nimbus']) await run('claude', ['mcp', 'remove', name], { fails: true });
	await run('claude', ['mcp', 'add', '--transport', 'http', 'nimbus-key', MCP, '--header', `Authorization: Bearer ${key}`]);
	await run('claude', ['mcp', 'add', '--transport', 'http', 'nimbus', MCP]);
	// It signs in only where somebody can type: `script` is a terminal.
	const { said } = await signInWith('script', ['-qec', 'claude mcp login nimbus', '/dev/null']);
	const { out } = await run('claude', ['mcp', 'list']);
	for (const name of ['nimbus-key', 'nimbus']) {
		check(`${name} is connected`, new RegExp(`^${name}: .*Connected`, 'm').test(out), out);
	}
	return said.match(/Claude[^\n]*/)?.[0];
});

step('codex', 'Codex connects with a key, and by signing in', async () => {
	fs.mkdirSync(path.join(WORK, 'home/codex'), { recursive: true });
	await run('codex', ['mcp', 'add', 'nimbus_key', '--url', MCP, '--bearer-token-env-var', 'NIMBUS_KEY']);
	// `add` finds out by itself that the server signs people in, and starts.
	const { said } = await signInWith('codex', ['mcp', 'add', 'nimbus', '--url', MCP]);
	const { out } = await run('codex', ['mcp', 'list']);
	check('both are there', out.includes('nimbus_key') && /^nimbus .*OAuth/m.test(out), out);
	return said.match(/Codex[^\n]*/)?.[0];
});

step('mcp-remote', 'an app that only starts local programs, through mcp-remote', async () => {
	const { Client } = await load('@modelcontextprotocol/sdk/client/index.js');
	const { StdioClientTransport } = await load('@modelcontextprotocol/sdk/client/stdio.js');
	const client = new Client({ name: 'rig', version: '1' });
	await client.connect(new StdioClientTransport({
		command: path.join(CLIENTS, 'node_modules/.bin/mcp-remote'),
		args: [MCP, '--header', 'Authorization:${AUTH}', '--no-oauth'],
		env: { PATH: process.env.PATH, HOME: path.join(WORK, 'home'), AUTH: `Bearer ${key}` },
		stderr: 'ignore'
	}));
	await useTools(client);
	await client.close();
});

step('web-page', "an AI app that is a web page of another site, as llama.cpp's own", async () => {
	const site = await new Promise((up) => { const s = http.createServer((q, r) => { r.setHeader('content-type', 'text/html'); r.end('<title>app</title>'); }); s.listen(0, '127.0.0.1', () => up(s)); });
	const context = await person();
	try {
		const page = await context.newPage();
		await page.goto(`http://127.0.0.1:${site.address().port}/`);
		const answer = await page.evaluate(async ([url, k]) => {
			const headers = { 'content-type': 'application/json', 'mcp-protocol-version': '2025-11-25' };
			const body = JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'tools/list' });
			const without = await fetch(url, { method: 'POST', headers, body });
			const with_ = await fetch(url, { method: 'POST', headers: { ...headers, authorization: `Bearer ${k}` }, body });
			return { ask: without.headers.get('www-authenticate'), tools: (await with_.json()).result.tools.length };
		}, [MCP, key]);
		check('it can read where to sign in', answer.ask?.includes('resource_metadata='), JSON.stringify(answer));
		check('and call with a key', answer.tools === 3, JSON.stringify(answer));
	} finally {
		await context.close();
		site.close();
	}
});

step('local-model', 'a small model on this machine answers from a file', async () => {
	const up = await fetch(`http://127.0.0.1:${MODEL_PORT}/health`).then((r) => r.ok, () => false);
	if (!up) throw new Skip('no model is running (AI_MODEL=0)');
	const { stdout } = await run(PYTHON, [path.join(HERE, 'ask.py'), 'model', MCP, key, `http://127.0.0.1:${MODEL_PORT}`,
		'Open my file about project Heron and tell me: under which name is the venue booked, and in which city is the launch?'], { seconds: 600 });
	const log = stdout.trim();
	const answer = log.slice(log.lastIndexOf('ANSWER'));
	check('it used the tools', /CALL search/.test(log) && /CALL fetch/.test(log), log);
	check('the answer is what the file says', /Albatross/i.test(answer) && /Lisbon/i.test(answer), log);
	return answer.replace(/^ANSWER:?\s*/, '').replace(/\s+/g, ' ').slice(0, 200);
});

// ---------------------------------------------------------------------------

const wanted = process.argv.slice(2);
const unknown = wanted.filter((w) => !steps.some((s) => s.name === w));
if (unknown.length) {
	console.error(`no such step: ${unknown.join(' ')} (there are: ${steps.map((s) => s.name).join(' ')})`);
	process.exit(2);
}
await people();
let failures = 0;
for (const s of steps.filter((s) => !wanted.length || wanted.includes(s.name))) {
	const started = Date.now();
	const took = () => `${((Date.now() - started) / 1000).toFixed(1)}s`;
	try {
		const note = await s.run();
		console.log(`ok       ${s.name.padEnd(12)} ${s.what} (${took()})${note ? `\n           ${note}` : ''}`);
	} catch (e) {
		if (e instanceof Skip) console.log(`skipped  ${s.name.padEnd(12)} ${e.message}`);
		else {
			failures++;
			console.log(`FAILED   ${s.name.padEnd(12)} ${s.what} (${took()})\n           ${e.message}`);
		}
	}
}
await browser?.close();
process.exit(failures ? 1 : 0);
