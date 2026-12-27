// What the steps in walk.mjs are written with: people, files, and a
// document open in one of the editors.
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import { createRequire } from 'node:module';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const require = createRequire(import.meta.url);
export const { chromium } = require('playwright');

export const NIMBUS = process.env.NIMBUS ?? 'http://localhost:8186';
export const COLLABORA = process.env.COLLABORA ?? 'http://127.0.0.1:9981';
export const WORK = process.env.WORK ?? '/var/tmp/office-interop';
const DOCS = path.join(path.dirname(fileURLToPath(import.meta.url)), 'docs.py');
const PASSWORD = process.env.PASSWORD ?? 'Made-up-pass-2026!';

export const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

/** Until `probe` answers something true; what it last threw or answered otherwise. */
export async function until(what, seconds, probe) {
	const end = Date.now() + seconds * 1000;
	let last;
	do {
		try {
			last = await probe();
			if (last) return last;
		} catch (e) {
			last = e.message;
		}
		await sleep(250);
	} while (Date.now() < end);
	throw new Error(`${what}: not within ${seconds}s (last: ${JSON.stringify(last)})`);
}

export function check(what, ok, detail = '') {
	if (!ok) throw new Error(`${what}${detail === '' ? '' : `: ${detail}`}`);
}

/** One row per line, columns split by `|`. */
export function sql(statement) {
	return execFileSync(
		process.env.CONTAINER_ENGINE ?? 'docker',
		['exec', 'office-interop-pg', 'psql', '-U', 'postgres', '-d', 'oxi_office', '-Atc', statement],
		{ encoding: 'utf8' }
	).trim();
}

/** Someone with an account, over the REST API. */
export class Person {
	/** The rig made `alex`, who administers it; others are made on first use. */
	static async named(name, admin) {
		const p = new Person();
		p.name = name;
		if (admin) {
			await admin.call('POST', '/api/admin/users', {
				username: name,
				email: `${name}@example.com`,
				password: PASSWORD,
				role: 'user'
			}, [200, 201, 409]);
		}
		const login = await p.call('POST', '/api/auth/login', { username: name, password: PASSWORD });
		p.token = login.access_token;
		p.id = login.user.full.user.id;
		p.home = (await p.call('GET', '/api/folders'))[0].id;
		return p;
	}

	async raw(method, url, init = {}) {
		const headers = { ...(this.token && { authorization: `Bearer ${this.token}` }), ...init.headers };
		return fetch(url.startsWith('http') ? url : NIMBUS + url, { method, ...init, headers });
	}

	async call(method, url, body, expect = [200, 201, 204]) {
		const r = await this.raw(method, url, body === undefined ? {} : {
			headers: { 'content-type': 'application/json' },
			body: JSON.stringify(body)
		});
		const text = await r.text();
		check(`${method} ${url}`, expect.includes(r.status), `${r.status} ${text.slice(0, 200)}`);
		return text && (r.headers.get('content-type') ?? '').includes('json') ? JSON.parse(text) : null;
	}

	async upload(file, name = path.basename(file)) {
		const form = new FormData();
		form.set('folder_id', this.home);
		form.set('file', new Blob([fs.readFileSync(file)]), name);
		const r = await this.raw('POST', '/api/files/upload', { body: form });
		check('upload', r.ok, `${r.status} ${(r.ok ? '' : await r.text()).slice(0, 200)}`);
		return (await r.json()).id;
	}

	async share(id, person, role) {
		return this.call('POST', '/api/grants', {
			subject: { type: 'user', id: person.id },
			resource: { type: 'file', id },
			role
		});
	}

	/** The file as stored now, read back (see docs.py). */
	async read(id, name) {
		const to = path.join(WORK, 'saved', `${Date.now()}-${name}`);
		const r = await this.raw('GET', `/api/files/${id}`);
		check('download', r.ok, r.status);
		fs.writeFileSync(to, Buffer.from(await r.arrayBuffer()));
		return readDoc(to);
	}

	/** A signed-in browser, its own. */
	async browser(chromium) {
		const context = await chromium.newContext({
			viewport: { width: 1400, height: 900 },
			acceptDownloads: true
		});
		// The editor's messages, as each window heard them.
		await context.addInitScript(() => {
			window.heard = [];
			addEventListener('message', (e) => {
				try {
					const m = typeof e.data === 'string' ? JSON.parse(e.data) : e.data;
					if (m?.MessageId) window.heard.push({ id: m.MessageId, values: m.Values ?? null });
				} catch {
					// Not one of theirs.
				}
			});
		});
		// Collabora's free edition greets every new browser with a dialog
		// and a tour, on top of the document.
		await context.addInitScript(
			([origin, version]) => {
				if (location.origin !== origin) return;
				localStorage.setItem('WSDWelcomeVersion', version);
				for (const app of ['text', 'spreadsheet', 'presentation', 'drawing'])
					localStorage.setItem(`${app}.onboardingTourSeen`, 'true');
			},
			[COLLABORA, (await (await fetch(`${COLLABORA}/hosting/capabilities`)).json()).productVersion]
		);
		const page = await context.newPage();
		await page.goto(`${NIMBUS}/login`);
		await page.locator('input[type=password]').waitFor();
		await page.locator('input[autocomplete^=username], input[type=text]').first().fill(this.name);
		await page.locator('input[type=password]').fill(PASSWORD);
		await page.keyboard.press('Enter');
		await page.waitForURL((u) => !u.pathname.startsWith('/login'), { timeout: 20_000 });
		return context;
	}
}

const OLD = { doc: 'docx', xls: 'xlsx', ppt: 'pptx', rtf: 'docx' };

/** What a document holds. The old formats go through Collabora's converter first. */
export async function readDoc(file) {
	const to = OLD[path.extname(file).slice(1)];
	if (to) file = await convert(file, to);
	return JSON.parse(execFileSync('python3', [DOCS, 'read', file], { encoding: 'utf8' }));
}

export async function convert(file, to, out = `${file}.${to}`) {
	const form = new FormData();
	form.set('data', new Blob([fs.readFileSync(file)]), path.basename(file));
	const r = await fetch(`${COLLABORA}/cool/convert-to/${to}`, { method: 'POST', body: form });
	check(`convert ${path.basename(file)} to ${to}`, r.ok, r.status);
	fs.writeFileSync(out, Buffer.from(await r.arrayBuffer()));
	return out;
}

export function makeDocs(dir) {
	execFileSync('python3', [DOCS, 'make', dir]);
}

const TEXT = /\.(docx?|od[tpf]|rtf|txt|dotx?|ott)$/i;
const SHEET = /\.(xlsx?|ods|csv|tsv|xltx?|ots)$/i;
export const kindOf = (name) => (TEXT.test(name) && !/\.odp$/i.test(name) ? 'text' : SHEET.test(name) ? 'sheet' : 'slides');

/** Documents that opened only after "Try Again". */
export const stalled = [];

/** A document open in an editor, at OxiNimbus's own page for it. */
export class Open {
	/** `from`: the page of ours it is opened from, by a link. */
	static async at(context, { id, name, editor, action = 'edit' }, from) {
		const o = new Open();
		Object.assign(o, { id, name, editor, kind: kindOf(name) });
		o.page = await context.newPage();
		o.errors = [];
		o.page.on('pageerror', (e) => o.errors.push(e.message));
		const started = Date.now();
		const query = new URLSearchParams({ action, ...(editor && { editor }) });
		const at = `/office/${id}?${query}`;
		await o.page.goto(NIMBUS + (from ?? at));
		if (from) {
			await o.page.locator('.app-shell, main').first().waitFor();
			await o.page.evaluate((href) => {
				const link = document.body.appendChild(document.createElement('a'));
				link.href = href;
				link.click();
				link.remove();
			}, at);
		}
		const loaded = o.heard('App_LoadingStatus', 60, (v) => v?.Status === 'Document_Loaded');
		// Collabora asks how to read the columns of a CSV before it opens it.
		if (editor === 'collabora' && name.endsWith('.csv')) {
			await until('its question', 30, () => o.frame);
			await o.frame.getByRole('button', { name: 'OK' }).click({ timeout: 30_000 });
		}
		// ONLYOFFICE 10.0.0 stays on its loading screen now and then; our page
		// says so after 20 seconds and offers this, as it does to a person.
		o.page
			.locator('.wopi__slow button')
			.click({ timeout: 45_000 })
			.then(() => stalled.push(`${editor} ${name}`), () => {});
		await loaded.catch(async (e) => {
			await o.shot(`not-opened-${editor}-${id}`);
			throw e;
		});
		o.loadedIn = Date.now() - started;
		return o;
	}

	/**
	 * From "loaded" to the first keystroke a person takes a moment; the
	 * editors need one too, and drop what is typed before it.
	 */
	async settle() {
		if (this.settled) return;
		this.settled = true;
		await sleep(3000);
		const plain = /\.(csv|txt)$/.test(this.name);
		if (plain && this.editor === 'collabora') {
			// It opens plain text to read first.
			await this.frame.getByText('Viewing', { exact: true }).last().click();
			await this.frame.getByText('Editing Mode', { exact: true }).last().click();
			await this.frame.getByText('Continue editing', { exact: true }).last().click();
			await sleep(1500);
		}
		// ONLYOFFICE asks how to read a CSV, after it says it is loaded.
		if (this.name.endsWith('.csv') && this.editor === 'onlyoffice') {
			await this.frame.getByText('OK', { exact: true }).last().click();
			await sleep(3000);
		}
		await sleep(500);
	}

	/** The editor said so, and our own page heard it through the host page. */
	async heard(message, seconds = 20, match = () => true) {
		return until(`${message} from ${this.editor}`, seconds, async () => {
			const all = await this.page.evaluate(() => window.heard);
			return all.find((m) => m.id === message && match(m.values));
		});
	}

	/** The frame that holds the document. */
	get frame() {
		const its = this.editor === 'collabora' ? '/cool.html' : '/web-apps/apps/';
		return this.page.frames().find((f) => f.url().includes(its));
	}

	/** Puts the cursor in the document and types. */
	async type(text) {
		await this.settle();
		const collabora = this.editor === 'collabora';
		const canvas = this.frame.locator(collabora ? '#document-canvas' : '#editor_sdk').first();
		await canvas.waitFor({ timeout: 30_000 });
		const box = await canvas.boundingBox();
		const kb = this.page.keyboard;
		if (this.kind === 'text') {
			await this.page.mouse.click(box.x + box.width / 2, box.y + 150);
			await sleep(400);
			await kb.press('Control+End');
			await kb.press('Enter');
			// ONLYOFFICE drops what follows a new line at once while others
			// are in the document.
			await sleep(500);
			await kb.type(text, { delay: 40 });
		} else if (this.kind === 'sheet') {
			await this.page.mouse.click(box.x + 260, box.y + 260);
			await sleep(400);
			await kb.type(text, { delay: 40 });
			await kb.press('Enter');
		} else {
			await this.page.mouse.click(box.x + box.width / 2, box.y + box.height / 2);
			await sleep(400);
			await kb.press('Escape');
			await kb.press('Tab');
			await sleep(400);
			if (collabora) await kb.press('F2');
			await sleep(400);
			await kb.press('Control+End');
			await kb.type(` ${text}`, { delay: 40 });
			await kb.press('Escape');
		}
		await sleep(800);
	}

	/** The text it shows, a text document's. The page is a picture, so the editor is asked. */
	async text() {
		await this.settle();
		if (this.editor === 'onlyoffice')
			return this.frame.evaluate(() => {
				window.Asc.editor.asc_EditSelectAll();
				return window.Asc.editor.asc_GetSelectedText();
			});
		return this.frame.evaluate(
			() =>
				new Promise((ok, no) => {
					const socket = window.app.socket.socket;
					const prefix = 'textselectioncontent:';
					const hear = async ({ data }) => {
						const text = typeof data === 'string' ? data : await new Response(data).text();
						if (!text.startsWith(prefix)) return;
						socket.removeEventListener('message', hear);
						ok(text.slice(prefix.length));
					};
					socket.addEventListener('message', hear);
					setTimeout(() => no(new Error('no text')), 10_000);
					socket.send('uno .uno:SelectAll');
					setTimeout(() => socket.send('gettextselection mimetype=text/plain;charset=utf-8'), 500);
				})
		);
	}

	/** An entry of the editor's File menu. */
	async menu(entry) {
		const file =
			this.editor === 'collabora'
				? this.frame.locator('#File-tab-label')
				: this.frame.getByText('File', { exact: true }).first();
		await file.click({ timeout: 10_000 });
		await sleep(500);
		await this.frame.getByText(entry, { exact: true }).first().click({ timeout: 15_000 });
	}

	/** ONLYOFFICE's tile for a format, on the page its menu shows. */
	async tile(format) {
		await this.frame.locator(`.btn-doc-format[aria-label="${format}"]`).locator('visible=true').click({ timeout: 15_000 });
	}

	/** Types into a question our own page asks, and sends it. */
	async answer(text) {
		const input = this.page.getByRole('dialog').last().getByRole('textbox');
		await input.waitFor({ timeout: 15_000 });
		await input.fill(text);
		await this.page.keyboard.press('Enter');
	}

	/** The name in our own bar over the editor. */
	async title() {
		return (await this.page.locator('.wopi__title').textContent()).trim();
	}

	async save() {
		await this.page.keyboard.press('Control+s');
	}

	async shot(name) {
		await this.page.screenshot({ path: path.join(WORK, `${name}.png`) });
	}

	/** The tab, not the document's own way out. */
	async close() {
		// ONLYOFFICE keeps what was typed for a second or two before it
		// sends it, and has the browser ask who closes the tab sooner.
		// Playwright closes without the question.
		if (this.editor === 'onlyoffice') await sleep(2500);
		await this.page.close({ runBeforeUnload: false });
	}
}

/** The content's own fingerprint: changes with every stored save. */
export const stored = (id) => sql(`select blob_hash from storage.files where id='${id}'`);
export const locked = (id) => sql(`select editor from storage.editor_locks where file_id='${id}' and expires_at>now()`);
