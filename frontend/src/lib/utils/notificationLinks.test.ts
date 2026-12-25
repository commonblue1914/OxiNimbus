import { describe, it, expect } from 'vitest';
import { discussionHref, notificationHref, resourceHref } from './notificationLinks';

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

describe('discussionHref', () => {
	it('opens the file onto its discussion', () => {
		expect(discussionHref({ file_id: 'f1' })).toBe('/discussion/f1');
		expect(discussionHref({ file_id: 'f1', thread_id: 't1', comment_id: 'c1' })).toBe(
			'/discussion/f1?thread=t1'
		);
		expect(discussionHref({ file_id: 'f1', suggestion_id: 's1' })).toBe(
			'/discussion/f1?suggestion=s1'
		);
		expect(discussionHref({})).toBeNull();
		expect(discussionHref(null)).toBeNull();
	});

	// Pin: a comment notification carries `file_id`, not `resource_id`.
	// Sending it through `resourceHref` gave a row with no link at all,
	// and a mention on a file shared by itself has no folder to open.
	it('is what the bell uses for discussion kinds', () => {
		expect(notificationHref('comment_mentioned', { file_id: 'f1', thread_id: 't1' })).toBe(
			'/discussion/f1?thread=t1'
		);
		expect(notificationHref('suggestion_decided', { file_id: 'f1', suggestion_id: 's1' })).toBe(
			'/discussion/f1?suggestion=s1'
		);
		expect(notificationHref('share_granted', { resource_type: 'folder', resource_id: 'd1' })).toBe(
			'/files/d1'
		);
	});
});
