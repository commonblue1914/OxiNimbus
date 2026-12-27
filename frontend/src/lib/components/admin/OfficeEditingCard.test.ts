import { it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor } from '@testing-library/svelte';

vi.mock('$lib/api/endpoints/wopi', () => ({
	fetchOfficeSettings: vi.fn(),
	saveOfficeSettings: vi.fn(),
	fetchOfficeEditors: vi.fn(async () => ({ enabled: false, editors: [] }))
}));

import {
	fetchOfficeEditors,
	fetchOfficeSettings,
	saveOfficeSettings,
	type SetOfficeSettingsDto
} from '$lib/api/endpoints/wopi';
import OfficeEditingCard from './OfficeEditingCard.svelte';

const m = (fn: unknown) => fn as ReturnType<typeof vi.fn>;
const settings = (over: Record<string, unknown> = {}) => ({
	available: true,
	enabled: true,
	editors: [
		{
			id: 'cool',
			name: 'Collabora Online',
			reachable: true,
			signs_requests: true,
			extension_count: 190
		},
		{
			id: 'oo',
			name: 'ONLYOFFICE Docs',
			reachable: true,
			signs_requests: true,
			extension_count: 93
		}
	],
	allowed_editors: null,
	default_editor: null,
	new_documents: 'opendocument',
	updated_by: null,
	updated_at: null,
	...over
});

beforeEach(() => {
	vi.clearAllMocks();
	m(fetchOfficeSettings).mockResolvedValue(settings());
	// The server stores what it was sent.
	m(saveOfficeSettings).mockImplementation(async (sent: SetOfficeSettingsDto) =>
		settings({ ...sent })
	);
});

const box = async (id: string) => (await screen.findByTestId(id)) as HTMLInputElement;
const sent = () => m(saveOfficeSettings).mock.lastCall?.[0] as SetOfficeSettingsDto;

it('takes an editor away, and its place as the default with it', async () => {
	m(fetchOfficeSettings).mockResolvedValue(settings({ default_editor: 'oo' }));
	render(OfficeEditingCard);
	await fireEvent.click(await box('admin-office-allow-oo-checkbox'));
	await waitFor(() => expect(saveOfficeSettings).toHaveBeenCalled());
	expect(sent()).toEqual({
		enabled: true,
		allowed_editors: ['cool'],
		default_editor: null,
		new_documents: 'opendocument'
	});
	// This admin's own "Open with" menu follows.
	expect(fetchOfficeEditors).toHaveBeenCalled();
	// One editor left: nothing to choose a default from.
	await waitFor(() => expect(screen.queryByTestId('admin-office-default-select')).toBeNull());
});

// The operator took the organization's only editor out of the server. Every
// box then sent the old default along and was refused, and the list to change
// it in shows from two editors on: no click got out of it.
it('gets out of a choice of an editor the server no longer has', async () => {
	m(fetchOfficeSettings).mockResolvedValue(
		settings({ allowed_editors: ['gone'], default_editor: 'gone' })
	);
	render(OfficeEditingCard);
	await fireEvent.click(await box('admin-office-allow-oo-checkbox'));
	await waitFor(() => expect(saveOfficeSettings).toHaveBeenCalled());
	expect(sent()).toMatchObject({ allowed_editors: ['oo'], default_editor: null });
});

// All ticked is "all", so an editor the operator adds later is included.
it('stores every editor ticked as no restriction', async () => {
	m(fetchOfficeSettings).mockResolvedValue(settings({ allowed_editors: ['cool'] }));
	render(OfficeEditingCard);
	await fireEvent.click(await box('admin-office-allow-oo-checkbox'));
	await waitFor(() => expect(sent()?.allowed_editors).toBeNull());
});

it('changes the default and what "New document" makes', async () => {
	render(OfficeEditingCard);
	await fireEvent.change(await screen.findByTestId('admin-office-default-select'), {
		target: { value: 'oo' }
	});
	await waitFor(() => expect(sent()?.default_editor).toBe('oo'));
	await fireEvent.change(await screen.findByTestId('admin-office-new-documents-select'), {
		target: { value: 'microsoft' }
	});
	await waitFor(() => expect(sent()?.new_documents).toBe('microsoft'));
	expect(sent().default_editor).toBe('oo');
});

// Pin (docs/architecture/ui-conventions.md): a refused save is shown in the
// card, and the box goes back to what the server holds rather than
// pretending the change was made.
it('shows a refusal in the card and puts the box back', async () => {
	m(fetchOfficeSettings).mockResolvedValue(settings({ allowed_editors: ['cool'] }));
	m(saveOfficeSettings).mockRejectedValue(new Error('choose at least one Office editor'));
	render(OfficeEditingCard);
	await fireEvent.click(await box('admin-office-allow-cool-checkbox'));
	expect((await screen.findByTestId('admin-office-error')).textContent).toContain('at least one');
	expect((await box('admin-office-allow-cool-checkbox')).checked).toBe(true);
});

it('says when the server has no editor, instead of a switch that does nothing', async () => {
	m(fetchOfficeSettings).mockResolvedValue(settings({ available: false, editors: [] }));
	render(OfficeEditingCard);
	await screen.findByTestId('admin-office-unavailable');
	expect(screen.queryByTestId('admin-office-checkbox')).toBeNull();
});

it('marks an editor that does not answer, or does not sign', async () => {
	m(fetchOfficeSettings).mockResolvedValue(
		settings({
			editors: [
				{ id: 'cool', name: 'C', reachable: false, signs_requests: null, extension_count: 0 },
				{ id: 'oo', name: 'O', reachable: true, signs_requests: false, extension_count: 93 }
			]
		})
	);
	render(OfficeEditingCard);
	expect((await screen.findByTestId('admin-office-editor-cool')).textContent).toContain(
		'Not answering'
	);
	expect(screen.getByTestId('admin-office-editor-oo').textContent).toContain('Requests not signed');
});
