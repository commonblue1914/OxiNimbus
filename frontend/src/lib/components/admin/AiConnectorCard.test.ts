import { it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor, within } from '@testing-library/svelte';

vi.mock('$lib/api/endpoints/aiConnector', () => ({
	THIS_COMPUTER: 'localhost',
	fetchAiConnectorSettings: vi.fn(),
	saveAiConnectorSettings: vi.fn()
}));

import { ApiError } from '$lib/api/client';
import {
	fetchAiConnectorSettings,
	saveAiConnectorSettings,
	type AiConnectorSettingsDto,
	type SetAiConnectorSettingsDto
} from '$lib/api/endpoints/aiConnector';
import { dialogs } from '$lib/stores/dialogs.svelte';
import AiConnectorCard from './AiConnectorCard.svelte';

const settings = (over: Partial<AiConnectorSettingsDto> = {}): AiConnectorSettingsDto => ({
	available: true,
	enabled: true,
	personal_keys: true,
	protected_files: 'block',
	network: 'follow',
	allowed_apps: [],
	url: 'https://cloud.example/mcp',
	sign_in: true,
	updated_by: null,
	updated_at: null,
	...over
});

const load = vi.mocked(fetchAiConnectorSettings);
const save = vi.mocked(saveAiConnectorSettings);

/** The card, once it shows what the server holds. */
async function show(over: Partial<AiConnectorSettingsDto> = {}) {
	load.mockResolvedValue(settings(over));
	render(AiConnectorCard);
	await screen.findByTestId('admin-ai-checkbox');
}

beforeEach(() => {
	vi.clearAllMocks();
	// The server stores what it was sent.
	save.mockImplementation(async (sent) => settings(sent));
});

const box = (id: string) => screen.getByTestId(id) as HTMLInputElement;
const button = (id: string) => screen.getByTestId(id) as HTMLButtonElement;
const sent = () => save.mock.lastCall?.[0] as SetAiConnectorSettingsDto;
const refused = (status: number, message: string) =>
	new ApiError(status, '', '/api/admin/tenant/ai-connector', 'InvalidInput', message);

it('shows what the server holds', async () => {
	await show({
		personal_keys: false,
		protected_files: 'allow',
		network: 'anywhere',
		allowed_apps: ['claude.ai', 'localhost'],
		updated_at: '2026-12-01T12:00:00Z'
	});
	expect(box('admin-ai-checkbox').checked).toBe(true);
	expect(box('admin-ai-keys-checkbox').checked).toBe(false);
	expect(box('admin-ai-protected-allow').checked).toBe(true);
	expect(box('admin-ai-protected-block').checked).toBe(false);
	expect(box('admin-ai-network-anywhere').checked).toBe(true);
	expect(box('admin-ai-url').value).toBe('https://cloud.example/mcp');
	expect(screen.getByTestId('admin-ai-app-claude.ai')).toBeTruthy();
	expect(screen.getByTestId('admin-ai-app-localhost').textContent).toContain('own computers');
	expect(screen.getByTestId('admin-ai-updated').textContent).toContain('2026');
	expect(screen.queryByTestId('admin-ai-no-sign-in')).toBeNull();
});

// PUT replaces the whole setting. A control that sent only its own field
// would be refused, and one that sent defaults for the rest would undo the
// administrator's other choices without a word.
it.each([
	['admin-ai-checkbox', { enabled: false }],
	['admin-ai-keys-checkbox', { personal_keys: false }],
	['admin-ai-protected-block', { protected_files: 'block' }],
	['admin-ai-network-follow', { network: 'follow' }],
	['admin-ai-suggest-chatgpt.com', { allowed_apps: ['claude.ai', 'chatgpt.com'] }]
] as const)('sends the whole setting when %s changes', async (id, change) => {
	const held = {
		enabled: true,
		personal_keys: true,
		protected_files: 'allow',
		network: 'anywhere',
		allowed_apps: ['claude.ai']
	} as const;
	await show({ ...held, allowed_apps: [...held.allowed_apps] });
	await fireEvent.click(screen.getByTestId(id));
	await waitFor(() => expect(save).toHaveBeenCalledTimes(1));
	expect(sent()).toEqual({ ...held, ...change });
});

// Pin (docs/architecture/ui-conventions.md): a refused save is shown in the
// card, and every control goes back to what the server holds rather than
// pretending the change was made. For radio buttons the browser has moved
// two of them.
it('puts the controls back and says so when a save is refused', async () => {
	await show();
	save.mockRejectedValue(new Error('no connection'));
	await fireEvent.click(box('admin-ai-keys-checkbox'));
	expect((await screen.findByTestId('admin-ai-error')).textContent).toContain('no connection');
	expect(box('admin-ai-keys-checkbox').checked).toBe(true);

	await fireEvent.click(box('admin-ai-network-anywhere'));
	await waitFor(() => expect(save).toHaveBeenCalledTimes(2));
	await waitFor(() => expect(box('admin-ai-network-follow').checked).toBe(true));
	expect(box('admin-ai-network-anywhere').checked).toBe(false);
});

// Found in review: the card is taller than a phone, and a refusal shown at
// its foot left the switch at the top jumping back without a word.
it.each([
	['admin-ai-keys-checkbox', 'Allow connection keys'],
	['admin-ai-protected-allow', 'Files that have to stay inside the organization'],
	['admin-ai-network-anywhere', 'Network rules'],
	['admin-ai-suggest-claude.ai', 'Allowed apps']
])('shows a refusal where %s is', async (id, group) => {
	await show();
	save.mockRejectedValue(new Error('no connection'));
	await fireEvent.click(screen.getByTestId(id));
	const error = await screen.findByTestId('admin-ai-error');
	expect(error.closest('.ai-card__group')?.textContent).toContain(group);
	expect(screen.getAllByRole('alert')).toHaveLength(1);
});

// Found in review: PUT replaces the whole setting, so a second save started
// before the first is answered would carry the first control's old value and
// undo it. Only the buttons being drawn disabled stood in the way.
it('saves one change at a time, and shows that the other was not made', async () => {
	await show();
	let done!: (held: AiConnectorSettingsDto) => void;
	save.mockReturnValueOnce(new Promise((r) => (done = r)));
	// Both before the card is drawn again with its controls disabled.
	box('admin-ai-keys-checkbox').click();
	box('admin-ai-network-anywhere').click();
	done(settings({ personal_keys: false }));
	await waitFor(() => expect(box('admin-ai-keys-checkbox').disabled).toBe(false));
	expect(save).toHaveBeenCalledTimes(1);
	expect(box('admin-ai-keys-checkbox').checked).toBe(false);
	expect(box('admin-ai-network-follow').checked).toBe(true);

	// The next one starts from the answer.
	await fireEvent.click(box('admin-ai-network-anywhere'));
	await waitFor(() => expect(save).toHaveBeenCalledTimes(2));
	expect(sent()).toMatchObject({ personal_keys: false, network: 'anywhere' });
});

it('explains itself and cannot be changed where the operator has it off', async () => {
	await show({ available: false, allowed_apps: ['claude.ai'] });
	expect(screen.getByTestId('admin-ai-unavailable').textContent).toContain(
		'OXICLOUD_ENABLE_AI_CONNECTOR'
	);
	// The choice is kept, and shown.
	expect(box('admin-ai-checkbox').checked).toBe(true);
	expect(screen.getByTestId('admin-ai-app-claude.ai')).toBeTruthy();
	for (const id of [
		'admin-ai-checkbox',
		'admin-ai-keys-checkbox',
		'admin-ai-app-input',
		'admin-ai-protected-allow',
		'admin-ai-network-anywhere'
	]) {
		expect(box(id).disabled, id).toBe(true);
	}
	expect(button('admin-ai-app-remove-claude.ai').disabled).toBe(true);
	expect(button('admin-ai-suggest-localhost').disabled).toBe(true);
});

it('leaves only the main switch usable while AI apps are off', async () => {
	await show({ enabled: false });
	expect(screen.getByTestId('admin-ai-off-hint')).toBeTruthy();
	expect(box('admin-ai-checkbox').disabled).toBe(false);
	expect(box('admin-ai-keys-checkbox').disabled).toBe(true);
	expect(box('admin-ai-network-follow').disabled).toBe(true);
	await fireEvent.click(box('admin-ai-checkbox'));
	await waitFor(() => expect(box('admin-ai-keys-checkbox').disabled).toBe(false));
	expect(screen.queryByTestId('admin-ai-off-hint')).toBeNull();
});

it('says that only keys work without a public https address', async () => {
	await show({ sign_in: false });
	expect(screen.getByTestId('admin-ai-no-sign-in').textContent).toContain('OXICLOUD_BASE_URL');
});

it('adds an app by its name, and shows the list the server made of it', async () => {
	await show({ allowed_apps: ['claude.ai'] });
	save.mockResolvedValue(settings({ allowed_apps: ['ai.example', 'claude.ai'] }));
	await fireEvent.input(box('admin-ai-app-input'), { target: { value: ' AI.Example ' } });
	await fireEvent.submit(screen.getByTestId('admin-ai-app-form'));
	await screen.findByTestId('admin-ai-app-ai.example');
	expect(sent().allowed_apps).toEqual(['claude.ai', 'AI.Example']);
	expect(box('admin-ai-app-input').value).toBe('');
	// A suggestion that is in the list is not offered again.
	expect(screen.queryByTestId('admin-ai-suggest-claude.ai')).toBeNull();
	expect(screen.getByTestId('admin-ai-suggest-chatgpt.com')).toBeTruthy();
});

it('says which name the server did not take, and keeps it for correction', async () => {
	await show();
	save.mockRejectedValue(refused(400, "'claude' is not a host name such as claude.ai, or …"));
	await fireEvent.input(box('admin-ai-app-input'), { target: { value: 'https://claude.ai/' } });
	await fireEvent.submit(screen.getByTestId('admin-ai-app-form'));
	const error = await within(screen.getByTestId('admin-ai-apps')).findByRole('alert');
	expect(error.textContent?.trim()).toBe(
		'“https://claude.ai/” is not a host name such as claude.ai.'
	);
	expect(box('admin-ai-app-input').value).toBe('https://claude.ai/');
	expect(box('admin-ai-app-input').getAttribute('aria-describedby')).toBe(error.id);
});

// A key works in any app. Whoever fills in the list to hold people to it has
// to learn that here, not from an access log.
it('warns that the list does not bind keys, only while both are in use', async () => {
	await show({ allowed_apps: ['claude.ai'] });
	expect(screen.getByTestId('admin-ai-keys-unbound')).toBeTruthy();
	await fireEvent.click(box('admin-ai-keys-checkbox'));
	await waitFor(() => expect(screen.queryByTestId('admin-ai-keys-unbound')).toBeNull());
});

// An empty list means any app, so taking the last one away opens the door
// instead of closing it.
it('asks before the last app is removed, and not before another', async () => {
	await show({ allowed_apps: ['chatgpt.com', 'claude.ai'] });
	await fireEvent.click(button('admin-ai-app-remove-chatgpt.com'));
	await waitFor(() => expect(sent()?.allowed_apps).toEqual(['claude.ai']));
	expect(dialogs.current).toBeNull();

	await fireEvent.click(button('admin-ai-app-remove-claude.ai'));
	await waitFor(() => expect(dialogs.current).not.toBeNull());
	expect(save).toHaveBeenCalledTimes(1);
	await dialogs.resolve(true);
	await waitFor(() => expect(sent().allowed_apps).toEqual([]));
	await waitFor(() =>
		expect(screen.getByTestId('admin-ai-apps-state').textContent).toContain('any AI app')
	);
});
