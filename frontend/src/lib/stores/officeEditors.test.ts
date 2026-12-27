import { it, expect, vi, beforeEach, afterEach } from 'vitest';

vi.mock('$lib/api/endpoints/wopi', () => ({ fetchOfficeEditors: vi.fn() }));

import { fetchOfficeEditors } from '$lib/api/endpoints/wopi';
import { officeEditors } from './officeEditors.svelte';

const lookup = fetchOfficeEditors as unknown as ReturnType<typeof vi.fn>;
const offer = {
	enabled: true,
	new_documents: 'opendocument',
	editors: [
		{
			id: 'cool',
			name: 'Collabora Online',
			extensions: { odt: ['edit', 'view'], doc: ['edit', 'view'], pdf: ['view'] }
		},
		{
			id: 'oo',
			name: 'ONLYOFFICE Docs',
			extensions: { odt: ['edit', 'view'], doc: ['view', 'convert'] }
		}
	]
};

beforeEach(() => {
	vi.useFakeTimers();
	vi.clearAllMocks();
	officeEditors.reset();
	lookup.mockResolvedValue(offer);
});
afterEach(() => vi.useRealTimers());

const ids = (editors: { id: string }[]) => editors.map((e) => e.id);

it('says which editors do what with a file, the default first', async () => {
	await officeEditors.ensure();
	expect(ids(officeEditors.able('Letter.ODT', 'edit'))).toEqual(['cool', 'oo']);
	expect(ids(officeEditors.able('old.doc', 'edit'))).toEqual(['cool']);
	expect(ids(officeEditors.able('old.doc', 'convert'))).toEqual(['oo']);
	expect(ids(officeEditors.opening('old.doc'))).toEqual(['cool', 'oo']);
	expect(ids(officeEditors.opening('scan.pdf'))).toEqual(['cool']);
	expect(officeEditors.able('scan.pdf', 'edit')).toEqual([]);
	expect(officeEditors.opening('photo.png')).toEqual([]);
	expect(officeEditors.opening('README')).toEqual([]);
});

it('asks once for everyone waiting, and again after a minute', async () => {
	await Promise.all([officeEditors.ensure(), officeEditors.ensure()]);
	await officeEditors.ensure();
	expect(lookup).toHaveBeenCalledTimes(1);
	vi.advanceTimersByTime(61_000);
	await officeEditors.ensure();
	expect(lookup).toHaveBeenCalledTimes(2);
});

// Until M4 a failed lookup was answered from a list of extensions written
// into the app, so a server with no editor opened every .docx in one.
it('offers nothing when it never got an answer', async () => {
	lookup.mockRejectedValue(new Error('offline'));
	await officeEditors.ensure();
	expect(officeEditors.opening('report.docx')).toEqual([]);
});

it('keeps what it knew when a later lookup fails', async () => {
	await officeEditors.ensure();
	lookup.mockRejectedValue(new Error('offline'));
	await officeEditors.refresh();
	expect(ids(officeEditors.able('a.odt', 'edit'))).toEqual(['cool', 'oo']);
});

it('drops an answer that arrives after the person signed out', async () => {
	let answer: (o: typeof offer) => void = () => {};
	lookup.mockReturnValue(new Promise((resolve) => (answer = resolve)));
	const asked = officeEditors.ensure();
	officeEditors.reset();
	answer(offer);
	await asked;
	expect(officeEditors.offer).toBeNull();
});
