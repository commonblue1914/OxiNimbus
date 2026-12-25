/**
 * Tests for `displayRole`, moved out of `$lib/api/endpoints/grants.test.ts`
 * when the helper was extracted to `$lib/utils/grantFormat.ts`.
 */
import { describe, it, expect } from 'vitest';
import { displayRole, offeredRoles, shareRoles } from './grantFormat';

describe('displayRole', () => {
	it('passes through canonical roles', () => {
		expect(displayRole('owner')).toBe('owner');
		expect(displayRole('editor')).toBe('editor');
		expect(displayRole('viewer')).toBe('viewer');
	});
	it('maps legacy roles and defaults to viewer', () => {
		expect(displayRole('contributor')).toBe('editor');
		expect(displayRole('mystery')).toBe('viewer');
		expect(displayRole(undefined)).toBe('viewer');
	});
	// Pin: the view-only role (M3 phase F) now has its own option. Collapsing
	// it to Viewer would label a person who cannot download as one who can,
	// and a role change saved from that row would widen them for real.
	it('keeps a secure viewer as itself', () => {
		expect(displayRole('secure_viewer')).toBe('secure_viewer');
	});
	// Pin: "Can comment" (M4) has its own option now. Collapsed to Viewer,
	// changing anything else on that member's row would have saved them
	// back as a viewer and silently taken their comments away.
	it('keeps a commenter as itself', () => {
		expect(displayRole('commenter')).toBe('commenter');
	});
	// Pin: an unknown role must still land on the weakest DOWNLOADING option,
	// never round up to Editor.
	it('never rounds an unknown role up', () => {
		expect(displayRole('future_role')).toBe('viewer');
	});
});

describe('shareRoles', () => {
	it('lists every role most privileged first, each once', () => {
		expect(shareRoles().map((r) => r.v)).toEqual([
			'owner',
			'editor',
			'commenter',
			'viewer',
			'secure_viewer'
		]);
	});
});

describe('offeredRoles', () => {
	const all = shareRoles();
	const values = (o: Parameters<typeof offeredRoles>[1]) => offeredRoles(all, o).map((r) => r.v);

	it('offers the secure option on files and folders while it is on', () => {
		expect(values({ kind: 'file', secureEnabled: true })).toContain('secure_viewer');
		expect(values({ kind: 'folder', secureEnabled: true })).toContain('secure_viewer');
	});
	// Pin: the server refuses the role while the switch is off (409) and on
	// drives and calendars (400); the picker must not offer a choice that
	// can only fail.
	it('hides it while off, and on drives and calendars', () => {
		expect(values({ kind: 'file', secureEnabled: false })).not.toContain('secure_viewer');
		expect(values({ kind: 'drive', secureEnabled: true })).not.toContain('secure_viewer');
		expect(values({ kind: 'calendar', secureEnabled: true })).not.toContain('secure_viewer');
	});
	// Pin: a member who already holds the role keeps it visible even when it
	// could not be granted today, so their row never misstates it.
	it('keeps it for a member who already holds it', () => {
		expect(values({ kind: 'file', secureEnabled: false, current: 'secure_viewer' })).toContain(
			'secure_viewer'
		);
	});

	it('offers "Can comment" on files and folders while comments are on', () => {
		expect(values({ kind: 'file', secureEnabled: false, commentsEnabled: true })).toContain(
			'commenter'
		);
		expect(values({ kind: 'folder', secureEnabled: false, commentsEnabled: true })).toContain(
			'commenter'
		);
	});
	// Pin: with comments off, or on a calendar, the role grants nothing a
	// viewer does not have; offering it would promise what the server
	// then refuses (403 on every comment).
	it('hides "Can comment" while comments are off, and off files', () => {
		expect(values({ kind: 'file', secureEnabled: false, commentsEnabled: false })).not.toContain(
			'commenter'
		);
		expect(values({ kind: 'file', secureEnabled: false })).not.toContain('commenter');
		expect(values({ kind: 'calendar', secureEnabled: false, commentsEnabled: true })).not.toContain(
			'commenter'
		);
	});
	it('keeps "Can comment" for a member who already holds it', () => {
		expect(
			values({ kind: 'file', secureEnabled: false, commentsEnabled: false, current: 'commenter' })
		).toContain('commenter');
	});
});
