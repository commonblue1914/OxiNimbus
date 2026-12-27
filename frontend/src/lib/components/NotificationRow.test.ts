import { describe, it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent } from '@testing-library/svelte';

const { store, goto } = vi.hoisted(() => ({
	store: { markRead: vi.fn(), delete: vi.fn() },
	goto: vi.fn()
}));
vi.mock('$lib/composables/useNotifications.svelte', () => ({ notifications: store }));
vi.mock('$app/navigation', () => ({ goto }));

import type { Notification } from '$lib/api/types';
import NotificationRow from './NotificationRow.svelte';

const payload = {
	share_id: 's1',
	name: 'Q3 plans',
	resource_type: 'folder',
	sender_name: 'Ada Lindqvist',
	partner_name: 'Aurora GmbH'
};

function row(over: Record<string, unknown> = payload): Notification {
	return {
		id: 'n1',
		kind: 'partner_share_received',
		payload: over,
		created_at: '2026-12-20T09:00:00Z',
		read_at: null
	};
}

/** The row's sentence, with runs of white space as one space. */
function sentence(container: HTMLElement) {
	return container.querySelector('.notif-item-text')?.textContent?.replace(/\s+/g, ' ').trim();
}

beforeEach(() => vi.clearAllMocks());

describe('a share from a partner organization', () => {
	// Pin: the row says who shared what, and from which organization. A
	// kind the bell has no sentence for reads "Notification
	// (partner_share_received).", which tells the reader nothing.
	it('says who shared what, and from where', () => {
		const { container } = render(NotificationRow, { row: row() });
		expect(sentence(container)).toBe('Ada Lindqvist at Aurora GmbH shared Q3 plans with you');
	});

	// Pin: the link and the row both open the list of what was shared with
	// the reader, where the share waits to be accepted. Nothing is accepted
	// by clicking the bell.
	it('opens the list, by its link and by the row', async () => {
		render(NotificationRow, { row: row() });
		const link = screen.getByText('Q3 plans');
		expect(link.tagName).toBe('A');
		expect(link.getAttribute('href')).toBe('/shared-with-me');

		await fireEvent.click(screen.getByTestId('notification-row'));
		expect(store.markRead).toHaveBeenCalledWith('n1');
		expect(goto).toHaveBeenCalledWith('/shared-with-me');
	});

	// Pin: the names were written by another organization. They are text:
	// one that looks like markup comes out as its characters, never as an
	// element in the bell.
	it('renders the names as text only', () => {
		const markup = '<img src=x onerror=alert(1)>';
		const { container } = render(NotificationRow, {
			row: row({
				...payload,
				name: markup,
				sender_name: '<b>Ada</b>',
				partner_name: '<i>Aurora</i>'
			})
		});
		expect(sentence(container)).toBe(`<b>Ada</b> at <i>Aurora</i> shared ${markup} with you`);
		expect(container.querySelector('.notif-item-text img, .notif-item-text b')).toBeNull();
		expect(container.querySelector('.notif-item-text i')).toBeNull();
	});

	// Pin: a payload that cannot be read falls back to the general line,
	// as any kind the bell cannot read does. Cast and rendered as it came,
	// the row would say "undefined at undefined shared undefined with you".
	it.each([
		['nothing in it', {}],
		['no sender', { ...payload, sender_name: undefined }],
		['an empty name', { ...payload, name: '' }]
	])('falls back to the general line for a payload with %s', async (_what, broken) => {
		const { container } = render(NotificationRow, { row: row(broken) });
		expect(sentence(container)).toBe('Notification (partner_share_received).');
		expect(sentence(container)).not.toContain('undefined');
		expect(container.querySelector('.notif-item-text a')).toBeNull();

		// Still a row that can be marked read; it just leads nowhere.
		await fireEvent.click(screen.getByTestId('notification-row'));
		expect(store.markRead).toHaveBeenCalledWith('n1');
		expect(goto).not.toHaveBeenCalled();
	});
});
