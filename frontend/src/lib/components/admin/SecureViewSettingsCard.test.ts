import { it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor } from '@testing-library/svelte';

vi.mock('$lib/api/endpoints/secureView', () => ({
	fetchSecureViewSettings: vi.fn(),
	setSecureViewEnabled: vi.fn(),
	fetchSecureViewStatus: vi.fn(async () => false)
}));

import { fetchSecureViewSettings, setSecureViewEnabled } from '$lib/api/endpoints/secureView';
import { secureView } from '$lib/stores/secureView.svelte';
import SecureViewSettingsCard from './SecureViewSettingsCard.svelte';

const m = (fn: unknown) => fn as ReturnType<typeof vi.fn>;

beforeEach(() => {
	vi.clearAllMocks();
	secureView.reset();
	m(fetchSecureViewSettings).mockResolvedValue({
		enabled: false,
		updated_by: null,
		updated_at: null
	});
});

it('turns secure view on, and tells the rest of the app', async () => {
	m(setSecureViewEnabled).mockResolvedValue({
		enabled: true,
		updated_by: 'a1',
		updated_at: '2026-12-23T12:00:00Z'
	});
	render(SecureViewSettingsCard);
	const box = (await screen.findByTestId('admin-secure-view-checkbox')) as HTMLInputElement;
	expect(box.checked).toBe(false);

	await fireEvent.click(box);

	await waitFor(() => expect(setSecureViewEnabled).toHaveBeenCalledWith(true));
	await screen.findByTestId('admin-secure-view-updated');
	expect(secureView.enabled).toBe(true);
});

// Pin (docs/architecture/ui-conventions.md): a refused save is shown in the
// card, and the box goes back to what the server holds rather than
// pretending the change was made.
it('shows a refusal in the card and puts the box back', async () => {
	m(setSecureViewEnabled).mockRejectedValue(new Error('Not allowed'));
	render(SecureViewSettingsCard);
	const box = (await screen.findByTestId('admin-secure-view-checkbox')) as HTMLInputElement;

	await fireEvent.click(box);

	expect((await screen.findByTestId('admin-secure-view-error')).textContent).toContain(
		'Not allowed'
	);
	expect(box.checked).toBe(false);
	expect(secureView.enabled).toBe(false);
});
