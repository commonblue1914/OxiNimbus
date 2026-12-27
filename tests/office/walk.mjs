// The steps of the office rig (run.sh). Each is what a person does with a
// document in a real editor, checked on both ends: what the editor shows
// and what the server has stored.
//
//   node walk.mjs                   every step
//   node walk.mjs formats rename    the named steps
//   node walk.mjs formats:onlyoffice   one of them, in one editor
//   OFFICE_FORMATS='docx odt' node walk.mjs formats
import fs from 'node:fs';
import path from 'node:path';
import {
	NIMBUS,
	Open,
	Person,
	WORK,
	check,
	chromium,
	convert,
	kindOf,
	locked,
	makeDocs,
	sleep,
	sql,
	stalled,
	stored,
	until
} from './lib.mjs';

const KEEP = 'KEEPSAKE paragraph written before the editor opened it';
const COMMENT = 'Is this paragraph still right';
const EDITORS = ['collabora', 'onlyoffice'];
const DOCS = path.join(WORK, 'docs');

const steps = [];
/** A step that runs once per editor. */
const inEach = (name, what, run) =>
	EDITORS.forEach((editor) => steps.push({ name, id: `${name}:${editor}`, what, run: () => run(editor) }));

/** One that is about Collabora alone. */
const inCollabora = (name, what, run) => steps.push({ name, id: `${name}:collabora`, what, run });

const seconds = (since) => `${((Date.now() - since) / 1000).toFixed(1)}s`;
const RUN = Date.now().toString(36).slice(-4);
let serial = 0;
/** A sample, uploaded under a name nothing else has. */
async function sample(ext, label, owner = alex) {
	const name = `${label} ${RUN}-${++serial}.${ext}`;
	return { name, id: await owner.upload(path.join(DOCS, `sample.${ext}`), name) };
}
const nameOf = (id) => sql(`select name from storage.files where id='${id}'`);
const idOf = (name) => sql(`select id from storage.files where name='${name.replaceAll("'", "''")}' and not is_trashed`);
const saved = (id, was, within = 60) => until('the save', within, () => stored(id) !== was);
const unlocked = (id, within = 60) => until('the lock let go', within, () => locked(id) === '');

// ---------------------------------------------------------------------------
// What each editor does with each format. Also writes the table that
// docs/architecture/office-editors.md carries.

const EDITED = (process.env.OFFICE_FORMATS ?? 'docx xlsx pptx odt ods odp doc xls ppt rtf csv txt').split(' ');
const CHANGES = new Set(['docx', 'odt', 'doc']);
const COMMENTS = new Set(['docx', 'xlsx', 'pptx', 'odt', 'ods', 'odp', 'doc', 'xls', 'ppt']);
const table = [];

async function edits(editor, ext) {
	const row = { editor, ext, opens: 'edit', saves: '', text: '', comments: 'n/a', changes: 'n/a' };
	table.push(row);
	const file = await sample(ext, `Format ${editor}`);
	const before = await alex.read(file.id, file.name);
	const was = stored(file.id);
	const doc = await Open.at(contexts.alex, { ...file, editor });
	try {
		await until('the lock', 10, () => locked(file.id) === editor);
		await doc.type('TYPEDHERE');
		await doc.shot(`format-${editor}-${ext}`);
		const pressed = Date.now();
		await doc.save();
		row.saves = await saved(file.id, was, editor === 'collabora' ? 20 : 2).then(
			() => `at once (${seconds(pressed)})`,
			() => ''
		);
	} finally {
		await doc.close();
	}
	const closed = Date.now();
	if (!row.saves) {
		await saved(file.id, was);
		row.saves = `after closing (${seconds(closed)})`;
	}
	await unlocked(file.id);
	const after = await alex.read(file.id, file.name);
	row.text = after.text.includes('TYPEDHERE') && after.text.includes(KEEP) ? 'kept' : 'LOST';
	if (COMMENTS.has(ext) && before.comments.includes(COMMENT))
		row.comments = after.comments.includes(COMMENT) ? 'kept' : 'lost';
	if (CHANGES.has(ext) && before.changes.insertions)
		row.changes = after.changes.insertions && after.changes.deletions ? 'kept' : 'lost';
	check(`${ext} text`, row.text === 'kept', JSON.stringify(after).slice(0, 300));
	return `${ext} ${row.saves}`;
}

inEach('formats', 'opens, takes typing and stores it, in every format it edits', async (editor) => {
	const can = EDITED.filter((ext) => offers(editor, ext).includes('edit'));
	const failed = [];
	const queue = [...can];
	await Promise.all(
		Array.from({ length: 3 }, async () => {
			for (let ext = queue.shift(); ext; ext = queue.shift())
				await edits(editor, ext).catch((e) => failed.push(`${ext}: ${e.message}`));
		})
	);
	for (const ext of EDITED.filter((e) => !can.includes(e)))
		table.push({ editor, ext, opens: offers(editor, ext).join(', ') || 'no' });
	check(`${failed.length} of ${can.length} formats`, !failed.length, failed.join('; '));
	return can.join(' ');
});

// ---------------------------------------------------------------------------

inEach('view', 'opened to read, takes no lock and stores nothing', async (editor) => {
	const exts = ['docx', 'xlsx', 'pdf'].filter((ext) => offers(editor, ext).includes('view'));
	for (const ext of exts) {
		const file = await sample(ext, 'View');
		const was = stored(file.id);
		const doc = await Open.at(contexts.alex, { ...file, editor, action: 'view' });
		check('locked while only read', locked(file.id) === '', locked(file.id));
		await doc.type('NOTHERE').catch(() => {});
		await doc.save();
		await doc.shot(`view-${editor}-${ext}`);
		await doc.close();
		await sleep(4000);
		check('content changed', stored(file.id) === was);
		check('locked after reading', locked(file.id) === '');
	}
	return exts.join(' ');
});

inEach('readers', 'someone who may only read sees what was saved last, not the typing', async (editor) => {
	const file = await sample('docx', 'Readers');
	await alex.share(file.id, priya, 'viewer');
	const was = stored(file.id);
	const his = await Open.at(contexts.alex, { ...file, editor });
	await his.type('NOTYETSAVED');
	const first = await Open.at(contexts.priya, { ...file, editor });
	const seen = await first.text();
	check('the first reader', seen.includes(KEEP) && !seen.includes('NOTYETSAVED'), seen);
	await his.save();
	await his.close();
	await saved(file.id, was);
	await unlocked(file.id);
	// The first one still has it open: one who comes now joins nothing old.
	const second = await Open.at(contexts.priya, { ...file, editor });
	const now = await second.text();
	check('a reader after the save', now.includes('NOTYETSAVED'), now);
	await first.close();
	await second.close();
	check('locked by a reader', locked(file.id) === '');
});

inEach('together', 'two people type into one document and both are stored', async (editor) => {
	const file = await sample('docx', 'Together');
	await alex.share(file.id, priya, 'editor');
	const was = stored(file.id);
	const [hers, his] = [
		await Open.at(contexts.alex, { ...file, editor }),
		await Open.at(contexts.priya, { ...file, editor })
	];
	await hers.type('FROMALEX');
	await his.type('FROMPRIYA');
	await sleep(1500);
	await hers.shot(`together-${editor}`);
	await hers.save();
	await hers.close();
	await sleep(2000);
	check('still locked for the one who stayed', locked(file.id) === editor, locked(file.id));
	await his.save();
	await sleep(500);
	await his.close();
	await saved(file.id, was);
	await unlocked(file.id);
	const { text } = await alex.read(file.id, file.name);
	check('both texts', text.includes('FROMALEX') && text.includes('FROMPRIYA'), text);
});

inEach('doors', 'no other way in replaces, trashes or deletes a document that is open', async (editor) => {
	const file = await sample('docx', 'Doors');
	const doc = await Open.at(contexts.alex, { ...file, editor });
	await until('the lock', 10, () => locked(file.id) === editor);
	const was = stored(file.id);
	const put = await alex.raw('PUT', `/webdav/${encodeURIComponent(file.name)}`, { body: 'x' });
	check('WebDAV PUT', put.status === 423, put.status);
	const trash = await alex.raw('DELETE', `/api/trash/files/${file.id}`);
	const gone = await alex.raw('DELETE', `/api/files/${file.id}`);
	check('delete', gone.status === 423, gone.status);
	check('trash', [404, 405, 423].includes(trash.status), trash.status);
	check('content', stored(file.id) === was && nameOf(file.id) === file.name);
	await doc.close();
	await unlocked(file.id);
	const after = await alex.raw('DELETE', `/api/files/${file.id}`);
	check('delete after closing', after.ok, after.status);
});

inEach('rename', 'a rename inside the editor renames the file and our title', async (editor) => {
	const file = await sample('docx', 'Rename');
	const to = `Renamed in ${editor} ${RUN}-${serial}`;
	const doc = await Open.at(contexts.alex, { ...file, editor });
	await doc.menu('Rename');
	await sleep(800);
	await doc.page.keyboard.press('Control+a');
	await doc.page.keyboard.type(to);
	await doc.page.keyboard.press('Enter');
	await until('the new name', 15, () => nameOf(file.id) === `${to}.docx`);
	await until('our title', 15, async () => (await doc.title()) === `${to}.docx`);
	await doc.type('AFTERRENAME');
	const was = stored(file.id);
	await doc.save();
	await doc.close();
	await saved(file.id, was);
	check('still one file', nameOf(file.id) === `${to}.docx`);
});

inEach('copy', '"Save as" stores a copy next to the file, in another format too', async (editor) => {
	const file = await sample('docx', 'Original');
	const doc = await Open.at(contexts.alex, { ...file, editor });
	const copy = `Copy in ${editor} ${RUN}-${serial}.odt`;
	if (editor === 'collabora') {
		await doc.menu('Save As');
		await doc.answer(copy);
	} else {
		await doc.menu('Save Copy As');
		await doc.tile('ODT');
		await sleep(1000);
		await doc.page.keyboard.press('Control+a');
		await doc.page.keyboard.type(copy.replace(/\.odt$/, ''));
		await doc.page.keyboard.press('Enter');
	}
	const id = await until('the copy', 20, () => idOf(copy));
	const { text } = await alex.read(id, copy);
	check('its text', text.includes(KEEP), text);
	await doc.close();
	await unlocked(file.id);
	await unlocked(id);
});

inEach('close', "the editor's own way out closes our page", async (editor) => {
	const file = await sample('docx', 'Close');
	const doc = await Open.at(contexts.alex, { ...file, editor });
	if (editor === 'onlyoffice') {
		await doc.menu('Close File');
	} else {
		// Collabora shows none inside another page's frame: ours it is.
		await doc.page.getByRole('button', { name: 'Close' }).first().click();
	}
	await doc.page.waitForURL((u) => u.pathname.startsWith('/files'), { timeout: 15_000 });
	await unlocked(file.id);
	await doc.close();
});

// ONLYOFFICE by itself stores nothing before everybody has left, and a
// crash until then loses all of it. See deploy/onlyoffice/autosave.json.
inEach('autosave', 'an open document is stored without anyone asking', async (editor) => {
	const file = await sample('docx', 'Autosave');
	const doc = await Open.at(contexts.alex, { ...file, editor });
	const was = stored(file.id);
	await doc.type('NOBODYPRESSEDSAVE');
	const started = Date.now();
	await until('a save', 90, () => stored(file.id) !== was);
	const took = Math.round((Date.now() - started) / 1000);
	check('still open', locked(file.id) === editor);
	const { text } = await alex.read(file.id, file.name);
	check('its text', text.includes('NOBODYPRESSEDSAVE') && text.includes(KEEP), text);
	await doc.close();
	await unlocked(file.id);
	return `after ${took}s`;
});

// Taking the frame away lost what was typed in the last second or two in
// ONLYOFFICE. A person who closes that soon is asked, and "stay" keeps it.
inEach('leave', 'words typed just before closing are not lost', async (editor) => {
	const asks = [];
	for (const [how, press] of [
		['closed', (page) => page.locator('.wopi__close').click()],
		['back', (page) => page.goBack()]
	]) {
		const file = await sample('docx', 'Leave');
		const doc = await Open.at(contexts.alex, { ...file, editor }, '/trash');
		let asked = 0;
		doc.page.on('dialog', (d) => {
			asked++;
			return d.dismiss();
		});
		const was = stored(file.id);
		await doc.type('SOME');
		await doc.page.keyboard.type('LASTWORDS', { delay: 20 });
		await press(doc.page);
		await sleep(1000);
		if (asked) {
			check('still open', new URL(doc.page.url()).pathname === `/office/${file.id}`, doc.page.url());
			await sleep(2500);
			await press(doc.page);
		}
		await doc.page.waitForURL((u) => u.pathname.startsWith('/files'), { timeout: 15_000 });
		check('asked once at most', asked < 2, asked);
		await doc.page.close();
		await saved(file.id, was);
		const { text } = await alex.read(file.id, file.name);
		check('its text', text.includes('LASTWORDS') && text.includes(KEEP), text);
		await unlocked(file.id);
		asks.push(`${how}: ${asked ? 'asked, stayed' : 'not asked'}`);
	}
	return asks.join(', ');
});

inEach('download', 'an export from the editor reaches the person', async (editor) => {
	const file = await sample('docx', 'Download');
	const doc = await Open.at(contexts.alex, { ...file, editor });
	let got;
	doc.page.on('download', (d) => (got = d));
	if (editor === 'collabora') {
		await doc.menu('Download');
		await doc.frame.getByText('PDF Document (.pdf)', { exact: true }).click();
	} else {
		await doc.menu('Download As');
		await doc.tile('PDF');
	}
	const to = path.join(WORK, 'saved', `export-${editor}.pdf`);
	await until('the download', 30, () => got);
	await got.saveAs(to);
	check('a PDF', fs.readFileSync(to).subarray(0, 5).toString() === '%PDF-');
	await doc.close();
	return got.suggestedFilename();
});

inEach('old', 'a file it only shows opens as a copy to edit', async (editor) => {
	if (!offers(editor, 'doc').includes('convert')) return 'edits .doc itself, nothing to do';
	const file = await sample('doc', 'Old');
	const doc = await Open.at(contexts.alex, { ...file, editor, action: 'view' });
	await doc.page.getByRole('button', { name: 'Edit a copy' }).click();
	const copy = await until('the copy', 30, () => idOf(file.name.replace(/\.doc$/, '.docx')));
	await doc.page
		.frameLocator('iframe')
		.frameLocator('iframe')
		.getByText('Open converted file')
		.last()
		.click({ timeout: 15_000 });
	await until('its page', 30, () => doc.page.url().includes(copy));
	doc.id = copy;
	await doc.heard('App_LoadingStatus', 40, (v) => v?.Status === 'Document_Loaded');
	const was = stored(copy);
	await doc.type('INTHECOPY');
	await doc.shot(`old-${editor}`);
	await doc.close();
	await saved(copy, was);
	const { text } = await alex.read(copy, 'copy.docx');
	check('its text', text.includes('INTHECOPY') && text.includes(KEEP), text);
	await unlocked(copy);
	check('the old one', nameOf(file.id) === file.name && locked(file.id) === '');
});

inEach('restart', 'a server restart in the middle of a session loses nothing', async (editor) => {
	const file = await sample('docx', 'Restart');
	const doc = await Open.at(contexts.alex, { ...file, editor });
	await doc.type('BEFORERESTART');
	const was = stored(file.id);
	await restartServer();
	check('the lock is still there', locked(file.id) === editor, locked(file.id));
	await doc.type('AFTERRESTART');
	await doc.save();
	await sleep(500);
	await doc.close();
	await saved(file.id, was);
	await unlocked(file.id);
	const { text } = await alex.read(file.id, file.name);
	check('both texts', text.includes('BEFORERESTART') && text.includes('AFTERRESTART'), text);
});

inEach('revoked', 'someone whose access is withdrawn stores nothing more', async (editor) => {
	const file = await sample('docx', 'Revoked');
	const { grants } = await alex.share(file.id, priya, 'editor');
	const doc = await Open.at(contexts.priya, { ...file, editor });
	await until('the lock', 10, () => locked(file.id) === editor);
	const was = stored(file.id);
	await doc.type('TOOLATE');
	await alex.call('DELETE', `/api/grants/${grants[0].id}`);
	const gone = Date.now();
	await doc.save();
	await sleep(3000);
	await doc.shot(`revoked-${editor}`);
	await doc.close();
	await sleep(20_000);
	check('content changed', stored(file.id) === was);
	const again = await priya.raw('GET', `/api/files/${file.id}`);
	check('download', again.status === 404 || again.status === 403, again.status);
	return `callbacks refused after ${refusals(gone).join(', ') || 'none'}`;
});

// Everyone at one address shares one document in Collabora, and it takes
// these two from people who may not write, too: the first left it "being
// renamed" for good, the second closed it on everybody, and what was not
// saved yet was gone (26.04.7.1). So readers get an address of their own.
inCollabora('hostile', "a reader who writes to the editor by hand can't undo someone's work", async () => {
	const orders = ['renamefile filename=hello', 'uno .uno:CloseDoc'];
	await Promise.all(
		orders.map(async (order) => {
			const file = await sample('docx', 'Hostile');
			await alex.share(file.id, priya, 'viewer');
			const was = stored(file.id);
			const his = await Open.at(contexts.alex, { ...file, editor: 'collabora' });
			await his.type('BEFOREIT');
			const hers = await Open.at(contexts.priya, { ...file, editor: 'collabora', action: 'view' });
			await hers.frame.evaluate((o) => window.app.socket.socket.send(o), order);
			await sleep(3000);
			await his.type('AFTERIT');
			await his.save();
			await sleep(500);
			await his.close();
			await saved(file.id, was);
			await unlocked(file.id);
			await hers.close();
			const { text } = await alex.read(file.id, file.name);
			check(order, text.includes('BEFOREIT') && text.includes('AFTERIT'), text);
		})
	);
	return orders.join(', ');
});

inCollabora('secure', 'shared view-only, every format is shown as pages and no editor opens', async () => {
	await alex.call('PUT', '/api/admin/tenant/secure-view', { enabled: true });
	const exts = [...EDITED, 'pdf'];
	await Promise.all(
		exts.map(async (ext) => {
			const file = await sample(ext, 'Secure');
			await alex.share(file.id, priya, 'secure_viewer');
			const it = await priya.call('GET', `/api/secure-view/files/${file.id}`);
			check(ext, it.kind === (ext === 'pdf' ? 'pdf' : 'office') && it.page_count === 1, JSON.stringify(it));
			for (const action of ['edit', 'view', 'convert']) {
				const url = `/api/wopi/editor-url?file_id=${file.id}&action=${action}&editor=collabora`;
				await priya.call('GET', url, undefined, [404]);
			}
			const page = await contexts.priya.newPage();
			await page.goto(`${NIMBUS}/secure-view/file/${file.id}`);
			const picture = page.locator('.secure-view__page img');
			await until(`the page of ${ext}`, 30, () => picture.evaluate((img) => img.naturalWidth > 600));
			check('an editor', (await page.locator('iframe').count()) === 0);
			await picture.screenshot({ path: path.join(WORK, `secure-${ext}.png`) });
			await page.close();
		})
	);
	return exts.join(' ');
});

// ---------------------------------------------------------------------------

/** When callbacks were refused after `since`, as the audit log has it. */
function refusals(since) {
	return fs
		.readFileSync(process.env.NIMBUS_LOG ?? path.join(WORK, 'oxinimbus.log'), 'utf8')
		.replace(/\x1b\[[0-9;]*m/g, '')
		.split('\n')
		.filter((l) => l.includes('audit') && l.includes('/wopi/'))
		.map((l) => Date.parse(l.slice(0, 27)) - since)
		.filter((ms) => ms >= 0)
		.map((ms) => `${(ms / 1000).toFixed(1)}s`);
}

let restarting = Promise.resolve();
async function restartServer() {
	const { execFile } = await import('node:child_process');
	const run = () =>
		new Promise((ok, no) =>
			execFile(path.join(import.meta.dirname, 'run.sh'), ['restart'], (e, out, err) => (e ? no(new Error(err)) : ok(out)))
		);
	restarting = restarting.then(run);
	return restarting;
}

// Made once per rig. The converter answers 503 to several at a time.
if (!fs.existsSync(path.join(DOCS, 'sample.pdf'))) {
	makeDocs(DOCS);
	for (const [from, to] of [['odp', 'pptx'], ['odt', 'doc'], ['ods', 'xls'], ['odp', 'ppt'], ['odt', 'pdf']])
		await convert(path.join(DOCS, `sample.${from}`), to, path.join(DOCS, `sample.${to}`));
}
const alex = await Person.named('alex');
const priya = await Person.named('priya', alex);
const offer = (await alex.call('GET', '/api/office-editing')).editors;
const offers = (editor, ext) => offer.find((e) => e.id === editor).extensions[ext] ?? [];
const browser = await chromium.launch();
const contexts = { alex: await alex.browser(browser), priya: await priya.browser(browser) };

const wanted = process.argv.slice(2);
const chosen = steps.filter((s) => !wanted.length || wanted.includes(s.name) || wanted.includes(s.id));
let failed = 0;
async function run(step) {
	const started = Date.now();
	try {
		const note = await step.run();
		console.log(`ok      ${step.id.padEnd(20)} ${step.what}${note ? ` [${note}]` : ''} (${seconds(started)})`);
	} catch (e) {
		failed++;
		console.log(`FAILED  ${step.id.padEnd(20)} ${step.what}\n        ${e.message.split('\n')[0]} (${seconds(started)})`);
	}
}
// Restarting the server would pull it from under the others, so that goes
// last; of the rest, three at a time.
const queue = chosen.filter((s) => s.name !== 'restart');
await Promise.all(
	Array.from({ length: Number(process.env.OFFICE_JOBS ?? 3) }, async () => {
		for (let step = queue.shift(); step; step = queue.shift()) await run(step);
	})
);
for (const step of chosen.filter((s) => s.name === 'restart')) await run(step);
await browser.close();

if (table.length) {
	const order = (r) => EDITORS.indexOf(r.editor) * 100 + EDITED.indexOf(r.ext);
	const lines = table
		.sort((a, b) => order(a) - order(b))
		.map((r) => `| ${r.editor} | ${r.ext} | ${kindOf(`x.${r.ext}`)} | ${r.opens} | ${r.saves ?? ''} | ${r.text ?? ''} | ${r.comments ?? ''} | ${r.changes ?? ''} |`);
	fs.writeFileSync(
		path.join(WORK, 'formats.md'),
		`| Editor | Format | Kind | Opens to | Stored | Text | Comments | Tracked changes |\n|---|---|---|---|---|---|---|---|\n${lines.join('\n')}\n`
	);
}
if (stalled.length) console.log(`opened only after "Try Again": ${stalled.join(', ')}`);
console.log(failed ? `${failed} of ${chosen.length} steps failed (${NIMBUS})` : `all ${chosen.length} steps passed`);
process.exit(failed ? 1 : 0);
