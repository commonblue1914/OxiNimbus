import { describe, it, expect } from 'vitest';
import {
	discussionHref,
	notificationHref,
	partnerShareHref,
	partnerSharePayload,
	resourceHref
} from './notificationLinks';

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

describe('a share from a partner organization', () => {
	const payload = {
		share_id: 's1',
		name: 'Q3 plans',
		resource_type: 'folder',
		sender_name: 'Ada Lindqvist',
		partner_name: 'Aurora GmbH'
	};

	it('reads the payload the server sends', () => {
		expect(partnerSharePayload(payload)).toEqual(payload);
		expect(partnerSharePayload({ ...payload, resource_type: 'file' })?.resource_type).toBe('file');
	});

	// Pin: the bell opens the list, where the share waits to be accepted.
	// Sent through `resourceHref` like an ordinary share, the row had no
	// link at all (there is no `resource_id`), and a link to the share
	// itself would be refused until it is accepted.
	it('opens the list of what was shared with the reader', () => {
		expect(partnerShareHref(payload)).toBe('/shared-with-me');
		expect(notificationHref('partner_share_received', payload)).toBe('/shared-with-me');
		expect(notificationHref('partner_share_received', { ...payload, resource_type: 'file' })).toBe(
			'/shared-with-me'
		);
	});

	// Pin: every name in the payload was written by another organization
	// and the row puts them in a sentence. A payload with one missing must
	// read as "not one of these", so the row falls back to its general
	// line instead of "undefined at undefined shared … with you".
	it('does not read a payload with a name missing', () => {
		for (const broken of [
			null,
			undefined,
			'partner_share_received',
			{},
			{ ...payload, share_id: undefined },
			{ ...payload, name: '' },
			{ ...payload, sender_name: '   ' },
			{ ...payload, partner_name: null },
			{ ...payload, sender_name: 7 }
		]) {
			expect(partnerSharePayload(broken), JSON.stringify(broken)).toBeNull();
			expect(notificationHref('partner_share_received', broken)).toBeNull();
		}
	});

	// The kind of item only picks a word or an icon; one this version does
	// not know is treated as a file, not as a reason to drop the row.
	it('treats an unknown kind of item as a file', () => {
		expect(partnerSharePayload({ ...payload, resource_type: 'calendar' })?.resource_type).toBe(
			'file'
		);
		expect(partnerSharePayload({ ...payload, resource_type: undefined })?.resource_type).toBe(
			'file'
		);
	});

	// Pin: a payload that happens to carry an ordinary share's fields must
	// not send the reader into this server's files. The kind decides.
	it('never links into the ordinary file pages', () => {
		expect(
			notificationHref('partner_share_received', {
				...payload,
				resource_id: 'd1',
				file_id: 'f1'
			})
		).toBe('/shared-with-me');
		expect(
			notificationHref('partner_share_received', { resource_type: 'folder', resource_id: 'd1' })
		).toBeNull();
	});
});
