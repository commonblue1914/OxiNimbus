import { it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor } from '@testing-library/svelte';

vi.mock('$lib/api/endpoints/aiConnector', () => ({
	THIS_COMPUTER: 'localhost',
	fetchAiConnector: vi.fn(),
	fetchAiConnections: vi.fn(),
	createAiKey: vi.fn(),
	disconnectAiApp: vi.fn()
}));
const { session } = vi.hoisted(() => ({
	session: { loaded: true, load: vi.fn(), isExternalUser: false }
}));
vi.mock('$lib/stores/session.svelte', () => ({ session }));

import { ApiError } from '$lib/api/client';
import {
	createAiKey,
	disconnectAiApp,
	fetchAiConnections,
	fetchAiConnector,
	type AiConnectionDto,
	type AiConnectorDto
} from '$lib/api/endpoints/aiConnector';
import { dialogs } from '$lib/stores/dialogs.svelte';
import { serverConfig } from '$lib/stores/serverConfig.svelte';
import AiAppsPage from './+page.svelte';

const connector = (over: Partial<AiConnectorDto> = {}): AiConnectorDto => ({
	enabled: true,
	url: 'https://cloud.example/mcp',
	sign_in: true,
	personal_keys: true,
	allowed_apps: [],
	...over
});

const app = (over: Partial<AiConnectionDto> = {}): AiConnectionDto => ({
	id: 'c1',
	kind: 'app',
	name: 'Claude',
	app_host: 'claude.ai',
	created_at: '2026-12-01T10:00:00Z',
	last_used_at: null,
	expires_at: null,
	...over
});
const key = (over: Partial<AiConnectionDto> = {}) =>
	app({ id: 'k1', kind: 'key', name: 'Laptop', app_host: null, ...over });

const refused = (status: number, errorType: string, message: string) =>
	new ApiError(status, '', '/api/ai-connector', errorType, message);

async function show(over: Partial<AiConnectorDto> = {}, connections: AiConnectionDto[] = []) {
	vi.mocked(fetchAiConnector).mockResolvedValue(connector(over));
	vi.mocked(fetchAiConnections).mockResolvedValue(connections);
	render(AiAppsPage);
	await screen.findByText('Connected apps and keys');
}

const text = (id: string) => screen.getByTestId(id).textContent ?? '';
const value = (id: string) => (screen.getByTestId(id) as HTMLInputElement).value;

async function makeKey(name: string, lasts?: string) {
	await fireEvent.input(screen.getByTestId('profile-ai-key-name'), { target: { value: name } });
	if (lasts) {
		await fireEvent.change(screen.getByTestId('profile-ai-key-lasts'), {
			target: { value: lasts }
		});
	}
	await fireEvent.submit(screen.getByTestId('profile-ai-key-form'));
}

beforeEach(() => {
	vi.resetAllMocks();
	session.isExternalUser = false;
	serverConfig.features = { ...serverConfig.features, ai_connector: true };
});

it('says how to connect an app, and what that means', async () => {
	await show();
	expect(value('profile-ai-url')).toBe('https://cloud.example/mcp');
	expect(text('profile-ai-steps')).toContain('press Allow');
	expect(text('profile-ai-leaves')).toContain('sent to whoever runs the AI');
	expect(screen.queryByTestId('profile-ai-allowed')).toBeNull();
	expect(screen.getByTestId('empty-state')).toBeTruthy();
});

// What was connected is kept while the connector is off and works again when
// it is turned back on. A page that showed only "switched off" would leave
// its owner no way to remove it.
it('still lists what is connected while AI apps are off, so it can be removed', async () => {
	await show({ enabled: false, personal_keys: false }, [app(), key()]);
	expect(text('profile-ai-off')).toContain('An administrator can turn them on');
	expect(screen.queryByTestId('profile-ai-connect')).toBeNull();
	expect(screen.queryByTestId('profile-ai-keys')).toBeNull();
	expect(text('profile-ai-connection-c1')).toContain('claude.ai');
	expect(screen.getByTestId('profile-ai-disconnect-k1')).toBeTruthy();
});

it('does not send people to their administrator when the server has it off', async () => {
	serverConfig.features = { ...serverConfig.features, ai_connector: false };
	await show({ enabled: false, personal_keys: false });
	expect(text('profile-ai-off')).toContain('Whoever runs the server');
});

it('offers only keys where apps cannot sign in', async () => {
	await show({ sign_in: false, allowed_apps: ['claude.ai'] });
	expect(text('profile-ai-no-sign-in')).toContain('Only connection keys work');
	expect(screen.queryByTestId('profile-ai-steps')).toBeNull();
	expect(screen.getByTestId('profile-ai-key-form')).toBeTruthy();
});

it('does not point at keys the organization does not allow', async () => {
	await show({ sign_in: false, personal_keys: false });
	expect(text('profile-ai-no-sign-in')).toContain('does not allow connection keys either');
	expect(text('profile-ai-keys-off')).toContain('does not allow connection keys');
	expect(screen.queryByTestId('profile-ai-key-form')).toBeNull();
});

// "localhost" is what the server calls the person's own computer. It means
// nothing to most people, so it is never shown.
it('never shows the word localhost', async () => {
	await show({ allowed_apps: ['claude.ai', 'localhost'] }, [app({ app_host: 'localhost' })]);
	expect(text('profile-ai-allowed')).toContain('claude.ai');
	expect(text('profile-ai-allowed')).toContain('Apps on your own computer');
	expect(text('profile-ai-connection-c1')).toContain('On your own computer');
	expect(document.body.textContent).not.toContain('localhost');
});

it('says when each connection was used and ends', async () => {
	await show({}, [
		app(),
		key({ last_used_at: new Date(Date.now() - 5 * 60_000).toISOString() }),
		key({ id: 'k2', expires_at: '2027-03-01T12:00:00Z' })
	]);
	const cell = (id: string, area: string) =>
		screen.getByTestId(`profile-ai-connection-${id}`).querySelector(`[data-area="${area}"]`)
			?.textContent;
	expect(cell('c1', 'lastused')).toContain('Never');
	expect(cell('c1', 'ends')).toContain('After 90 days without use');
	expect(cell('k1', 'app')).toContain('Connection key');
	expect(cell('k1', 'lastused')).toContain('5 minutes ago');
	expect(cell('k1', 'ends')).toContain('After 90 days without use');
	expect(cell('k2', 'ends')).toContain('2027');
});

it('marks what the organization stopped allowing after it was connected', async () => {
	await show({ personal_keys: false, allowed_apps: ['chatgpt.com'] }, [
		app(),
		key(),
		app({ id: 'c2', app_host: 'chatgpt.com' })
	]);
	expect(text('profile-ai-connection-c1')).toContain('does not allow this');
	expect(text('profile-ai-connection-k1')).toContain('does not allow this');
	expect(text('profile-ai-connection-c2')).not.toContain('does not allow this');
});

// The server keeps only a fingerprint of the key. It is shown with everything
// needed to use it, and nothing of it stays on the page afterwards.
it('shows a new key once, ready to use, and nothing of it after closing', async () => {
	await show();
	vi.mocked(createAiKey).mockResolvedValue({
		key: 'oxiai_secret',
		connection: key({ name: 'AI on my laptop' })
	});
	vi.mocked(fetchAiConnections).mockResolvedValue([key({ name: 'AI on my laptop' })]);
	await makeKey(' AI on my laptop ');

	await screen.findByTestId('profile-ai-created');
	expect(createAiKey).toHaveBeenCalledWith({ name: 'AI on my laptop', expires_in_days: 90 });
	expect(value('profile-ai-created-key')).toBe('oxiai_secret');
	expect(value('profile-ai-created-header')).toBe('Authorization: Bearer oxiai_secret');
	expect(JSON.parse(text('profile-ai-created-sample-text'))).toEqual({
		mcpServers: {
			oxinimbus: {
				type: 'http',
				url: 'https://cloud.example/mcp',
				headers: { Authorization: 'Bearer oxiai_secret' }
			}
		}
	});
	// The list below has it too.
	await screen.findByTestId('profile-ai-connection-k1');

	await fireEvent.click(screen.getByTestId('profile-ai-created-done'));
	await waitFor(() => expect(screen.queryByTestId('profile-ai-created')).toBeNull());
	expect(document.body.innerHTML).not.toContain('oxiai_secret');
	expect([...document.querySelectorAll('input')].map((i) => i.value)).not.toContain('oxiai_secret');
	expect(value('profile-ai-key-name')).toBe('');
	// The button that opened the dialog is switched off again.
	await waitFor(() => expect(document.activeElement?.textContent).toContain('Connected apps'));
});

it('asks for a key without an end date by leaving the date out', async () => {
	await show();
	vi.mocked(createAiKey).mockResolvedValue({ key: 'oxiai_x', connection: key() });
	await makeKey('Laptop', 'never');
	await waitFor(() =>
		expect(createAiKey).toHaveBeenCalledWith({ name: 'Laptop', expires_in_days: null })
	);
});

it('says in the form why there is no key, and keeps the name', async () => {
	await show(
		{},
		Array.from({ length: 50 }, (_, i) => app({ id: `c${i}` }))
	);
	vi.mocked(createAiKey).mockRejectedValue(
		refused(400, 'InvalidInput', 'You have 50 AI connections, the most there can be.')
	);
	await makeKey('Laptop');
	expect((await screen.findByTestId('profile-ai-key-error')).textContent).toContain(
		'Disconnect one first'
	);
	expect(value('profile-ai-key-name')).toBe('Laptop');
	expect(screen.queryByTestId('profile-ai-created')).toBeNull();
});

it('takes the form away when the organization has turned keys off meanwhile', async () => {
	await show();
	vi.mocked(createAiKey).mockRejectedValue(refused(403, 'AccessDenied', 'not allowed'));
	vi.mocked(fetchAiConnector).mockResolvedValue(connector({ personal_keys: false }));
	await makeKey('Laptop');
	expect((await screen.findByTestId('profile-ai-keys-off')).textContent).toContain(
		'does not allow connection keys'
	);
	expect(screen.queryByTestId('profile-ai-key-form')).toBeNull();
});

it('asks before it disconnects, then reads the list again', async () => {
	await show({}, [app()]);
	await fireEvent.click(screen.getByTestId('profile-ai-disconnect-c1'));
	await waitFor(() => expect(dialogs.current?.opts.title).toBe('Disconnect Claude?'));
	expect(dialogs.current?.opts.message).toContain('can no longer read your files');
	expect(disconnectAiApp).not.toHaveBeenCalled();

	vi.mocked(fetchAiConnections).mockResolvedValue([]);
	await dialogs.resolve(true);
	expect(disconnectAiApp).toHaveBeenCalledWith('c1');
	await waitFor(() => expect(screen.queryByTestId('profile-ai-connection-c1')).toBeNull());
	// Its button went with the row: the keyboard must not be left on nothing.
	await waitFor(() => expect(document.activeElement?.textContent).toContain('Connected apps'));
});

// Found in review: after two disconnects in a row, the list asked for after
// the first could arrive last, and showed the second app as still connected.
it('shows the newest list, whichever answer comes last', async () => {
	await show({}, [app(), key()]);
	let slow!: (list: AiConnectionDto[]) => void;
	vi.mocked(fetchAiConnections).mockReturnValueOnce(new Promise((r) => (slow = r)));
	await fireEvent.click(screen.getByTestId('profile-ai-disconnect-c1'));
	await waitFor(() => expect(dialogs.current).not.toBeNull());
	await dialogs.resolve(true);

	vi.mocked(fetchAiConnections).mockResolvedValueOnce([]);
	await fireEvent.click(screen.getByTestId('profile-ai-disconnect-k1'));
	await waitFor(() => expect(dialogs.current?.opts.title).toBe('Disconnect Laptop?'));
	await dialogs.resolve(true);
	await screen.findByTestId('empty-state');

	slow([key()]);
	await new Promise((r) => setTimeout(r));
	expect(screen.queryByTestId('profile-ai-connection-k1')).toBeNull();
});

it('leaves the app alone when the answer is no', async () => {
	await show({}, [app()]);
	await fireEvent.click(screen.getByTestId('profile-ai-disconnect-c1'));
	await waitFor(() => expect(dialogs.current).not.toBeNull());
	dialogs.cancel();
	expect(disconnectAiApp).not.toHaveBeenCalled();
	expect(screen.getByTestId('profile-ai-connection-c1')).toBeTruthy();
});

it('keeps a failed disconnect in the dialog, and takes "already gone" for done', async () => {
	await show({}, [app()]);
	await fireEvent.click(screen.getByTestId('profile-ai-disconnect-c1'));
	await waitFor(() => expect(dialogs.current).not.toBeNull());
	vi.mocked(disconnectAiApp).mockRejectedValueOnce(new Error('no connection'));
	await dialogs.resolve(true);
	expect(dialogs.error).toBe('no connection');
	expect(dialogs.current).not.toBeNull();

	vi.mocked(disconnectAiApp).mockRejectedValueOnce(refused(404, 'NotFound', 'gone'));
	vi.mocked(fetchAiConnections).mockResolvedValue([]);
	await dialogs.resolve(true);
	expect(dialogs.current).toBeNull();
	await waitFor(() => expect(screen.queryByTestId('profile-ai-connection-c1')).toBeNull());
});

it('shows a failed load in place, with a way to try again', async () => {
	vi.mocked(fetchAiConnector).mockRejectedValue(new Error('no connection'));
	vi.mocked(fetchAiConnections).mockResolvedValue([]);
	render(AiAppsPage);
	expect((await screen.findByTestId('profile-ai-load-error')).textContent).toContain(
		'no connection'
	);
	vi.mocked(fetchAiConnector).mockResolvedValue(connector());
	await fireEvent.click(screen.getByTestId('profile-ai-retry'));
	await screen.findByTestId('profile-ai-connect');
	expect(screen.queryByTestId('profile-ai-load-error')).toBeNull();
});

it('tells a guest instead of asking a server that refuses them', async () => {
	session.isExternalUser = true;
	render(AiAppsPage);
	expect((await screen.findByTestId('profile-ai-guest')).textContent).toContain('members');
	expect(fetchAiConnector).not.toHaveBeenCalled();
});
