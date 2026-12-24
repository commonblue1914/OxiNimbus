import { describe, it, expect } from 'vitest';
import { resourceHref } from './notificationLinks';

describe('resourceHref', () => {
	it('opens ordinary shares where they always did', () => {
		expect(resourceHref({ resource_type: 'folder', resource_id: 'd1', role: 'viewer' })).toBe(
			'/files/d1'
		);
		expect(resourceHref({ resource_type: 'file', resource_id: 'f1', role: 'editor' })).toBe(
			'/shared-with-me?file=f1'
		);
		expect(
			resourceHref({ resource_type: 'drive', resource_id: 'x', navigate_folder_id: 'r1' })
		).toBe('/files/r1');
		expect(resourceHref({ resource_type: 'calendar', resource_id: 'c1' })).toBeNull();
		expect(resourceHref(null)).toBeNull();
	});
	// Pin: a view-only share must open in the secure viewer. The ordinary
	// folder page and the file preview read the bytes, which the server
	// refuses a secure viewer — the bell would lead to an error page.
	it('opens view-only shares in the secure viewer', () => {
		expect(
			resourceHref({ resource_type: 'folder', resource_id: 'd1', role: 'secure_viewer' })
		).toBe('/secure-view/folder/d1');
		expect(resourceHref({ resource_type: 'file', resource_id: 'f1', role: 'secure_viewer' })).toBe(
			'/secure-view/file/f1'
		);
	});
});
