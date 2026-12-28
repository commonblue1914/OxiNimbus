import { describe, it, expect } from 'vitest';
import { flowDestination } from './pendingFlow';

describe('flowDestination', () => {
	// The page comes from this map and never from the server, so nothing a
	// server answer or a link says can aim the browser.
	it.each([
		['nextcloud_pairing', '/nextcloud/grant?flow=ab12'],
		['ai_connector', '/connect-app?flow=ab12']
	])('%s goes on at its own page', (kind, path) => {
		expect(flowDestination(kind, 'ab12')).toBe(path);
	});

	it('has no page for a kind it does not know', () => {
		expect(flowDestination('something_new', 'ab12')).toBeNull();
		expect(flowDestination('https://evil.example', 'ab12')).toBeNull();
	});

	it('keeps the token inside its parameter', () => {
		expect(flowDestination('ai_connector', 'a&b#c')).toBe('/connect-app?flow=a%26b%23c');
	});
});
