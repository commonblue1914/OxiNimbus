import { describe, it, expect } from 'vitest';
import { ApiError } from '$lib/api/client';
import { isViewOnly, secureViewPath, secureViewProblem } from './secureView';

describe('isViewOnly', () => {
	// Pin: "view" without "read" is the secure viewer. An item that also
	// carries read (a second, ordinary share) downloads like any other.
	it('is view without read', () => {
		expect(isViewOnly(['view'])).toBe(true);
		expect(isViewOnly(['read', 'view'])).toBe(false);
		expect(isViewOnly(['read'])).toBe(false);
		expect(isViewOnly([])).toBe(false);
		expect(isViewOnly(undefined)).toBe(false);
	});
});

describe('secureViewPath', () => {
	it('addresses the file and folder pages', () => {
		expect(secureViewPath('file', 'f1')).toBe('/secure-view/file/f1');
		expect(secureViewPath('folder', 'd 1')).toBe('/secure-view/folder/d%201');
	});
});

describe('secureViewProblem', () => {
	// Pin: the server answers 403 only for "the organization turned it off"
	// and 404 for everything the caller may not see. Two different messages,
	// and neither may claim the item exists.
	it('tells the switch apart from a missing item', () => {
		expect(secureViewProblem(new ApiError(403, 'Forbidden', '/x')).title).toBe(
			'Secure view is turned off'
		);
		expect(secureViewProblem(new ApiError(404, 'Not Found', '/x')).title).toBe('Not available');
		expect(secureViewProblem(new Error('boom')).hint).toBe('boom');
	});

	// Pin: an Office file is drawn from a PDF the editor makes first, and a
	// busy editor answers 503. That passes, so only then is a retry offered.
	it('offers to try again only while the server is busy', () => {
		const busy = secureViewProblem(new ApiError(503, 'Service Unavailable', '/x'));
		expect(busy.title).toBe('The server is busy');
		expect(busy.retry).toBe(true);
		expect(secureViewProblem(new ApiError(404, 'Not Found', '/x')).retry).toBeUndefined();
	});
});
