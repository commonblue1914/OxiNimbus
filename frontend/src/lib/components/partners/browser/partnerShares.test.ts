import { describe, it, expect } from 'vitest';
import type { PartnerShareItemDto } from '$lib/api/endpoints/partners';
import {
	folderNameProblem,
	namesInFolder,
	partnerShareParams,
	pathNames,
	sortedItems
} from './partnerShares';

function item(name: string, isFolder = false): PartnerShareItemDto {
	return { name, is_folder: isFolder };
}

describe('partnerShareParams and pathNames', () => {
	// Pin: a name from a partner goes into the address encoded by itself.
	// Unencoded, a "?" or "#" in a folder's name would end the address
	// there and the link would open a different folder than the one named.
	it('encodes every name by itself', () => {
		expect(partnerShareParams('s1')).toEqual({ id: 's1', path: '' });
		expect(partnerShareParams('s1', ['Q3 plans', '100% done?', 'a#b'])).toEqual({
			id: 's1',
			path: 'Q3%20plans/100%25%20done%3F/a%23b'
		});
		expect(partnerShareParams('a/b').id).toBe('a%2Fb');
	});

	// Pin: the router hands the rest of the address over already decoded.
	// Decoding it a second time throws on a "%" that is simply part of a
	// name, and the folder "100% done" could never be opened.
	it('takes the names in the address as they are', () => {
		expect(pathNames(undefined)).toEqual([]);
		expect(pathNames('')).toEqual([]);
		expect(pathNames('Q3 plans/100% done?')).toEqual(['Q3 plans', '100% done?']);
		expect(pathNames('/Drafts//')).toEqual(['Drafts']);
	});
});

describe('folderNameProblem', () => {
	// Pin: these names are refused before anything is sent. "/" and "\"
	// would create the folder somewhere else than the one on screen, and
	// "." and ".." are not names: the partner's server would be asked to
	// create its own current or parent folder.
	it('refuses names that are not one folder name', () => {
		for (const name of ['', '.', '..', 'a/b', 'a\\b', '/', '\\']) {
			expect(folderNameProblem(name), JSON.stringify(name)).not.toBeNull();
		}
	});

	it('lets an ordinary name through, dots and all', () => {
		for (const name of ['Drafts', 'v1.2', '.hidden', 'Q3 plans', '...']) {
			expect(folderNameProblem(name), JSON.stringify(name)).toBeNull();
		}
	});
});

describe('sortedItems', () => {
	it('lists folders first, then by name, numbers in their order', () => {
		const names = sortedItems([
			item('report 10.pdf'),
			item('Zeta', true),
			item('report 2.pdf'),
			item('alpha', true),
			item('Budget.xlsx')
		]).map((i) => i.name);
		expect(names).toEqual(['alpha', 'Zeta', 'Budget.xlsx', 'report 2.pdf', 'report 10.pdf']);
	});

	// Pin: the listing is written by another server. A row without a name,
	// or a second row with a name already listed, cannot be addressed: its
	// link and its download would lead to a different item than the row says.
	it('leaves out what cannot be addressed', () => {
		const names = sortedItems([item(''), item('a.txt'), item('a.txt'), item('b.txt')]).map(
			(i) => i.name
		);
		expect(names).toEqual(['a.txt', 'b.txt']);
	});

	it('does not reorder the list it was given', () => {
		const given = [item('b'), item('a')];
		sortedItems(given);
		expect(given.map((i) => i.name)).toEqual(['b', 'a']);
	});
});

describe('namesInFolder', () => {
	it('tells a folder from a file by name', () => {
		const taken = namesInFolder([item('Drafts', true), item('plan.pdf')]);
		expect(taken.get('Drafts')).toBe(true);
		expect(taken.get('plan.pdf')).toBe(false);
		expect(taken.get('new.pdf')).toBeUndefined();
	});
});
