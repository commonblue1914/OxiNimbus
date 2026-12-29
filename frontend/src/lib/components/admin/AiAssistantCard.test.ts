import { it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor } from '@testing-library/svelte';

vi.mock('$lib/api/endpoints/aiAssistant', () => ({
	fetchAiAssistant: vi.fn(),
	fetchAiAssistantSettings: vi.fn(),
	saveAiAssistantSettings: vi.fn(),
	testAiAssistant: vi.fn()
}));

import { ApiError } from '$lib/api/client';
import {
	fetchAiAssistantSettings,
	saveAiAssistantSettings,
	testAiAssistant,
	type AiAssistantSettingsDto,
	type SetAiAssistantSettingsDto
} from '$lib/api/endpoints/aiAssistant';
import { aiAssistant } from '$lib/stores/aiAssistant.svelte';
import AiAssistantCard from './AiAssistantCard.svelte';

const settings = (over: Partial<AiAssistantSettingsDto> = {}): AiAssistantSettingsDto => ({
	available: true,
	enabled: false,
	api_style: 'openai',
	base_url: '',
	model: '',
	has_api_key: false,
	api_key_unreadable: false,
	protected_files: 'block',
	local_addresses: [],
	updated_by: null,
	updated_at: null,
	...over
});

const load = vi.mocked(fetchAiAssistantSettings);
const save = vi.mocked(saveAiAssistantSettings);
const test = vi.mocked(testAiAssistant);

async function show(over: Partial<AiAssistantSettingsDto> = {}) {
	load.mockResolvedValue(settings(over));
	render(AiAssistantCard);
	await screen.findByTestId('admin-assistant-checkbox');
}

beforeEach(() => {
	vi.clearAllMocks();
	aiAssistant.reset();
	// The server stores what it was sent, and never hands a key back.
	save.mockImplementation(async ({ api_key, ...sent }) =>
		settings({ ...sent, has_api_key: api_key !== undefined && api_key !== '' })
	);
});

const field = (id: string) => screen.getByTestId(id) as HTMLInputElement;
const button = (id: string) => screen.getByTestId(id) as HTMLButtonElement;
const sent = () => save.mock.lastCall?.[0] as SetAiAssistantSettingsDto;
const type = (id: string, value: string) => fireEvent.input(field(id), { target: { value } });

it('starts off, closed to protected files, with nothing to save', async () => {
	await show();
	expect(field('admin-assistant-checkbox').checked).toBe(false);
	expect(field('admin-assistant-protected-block').checked).toBe(true);
	expect(button('admin-assistant-save').disabled).toBe(true);
	expect(button('admin-assistant-test').disabled).toBe(true);
});

it('saves a model of any kind as one document, and tells the sidebar', async () => {
	await show();
	await fireEvent.click(field('admin-assistant-checkbox'));
	// On without an address: the server would refuse, so the card says it.
	expect(screen.getByTestId('admin-assistant-incomplete')).toBeTruthy();
	expect(button('admin-assistant-save').disabled).toBe(true);

	await type('admin-assistant-address', ' http://ollama:11434/v1 ');
	await type('admin-assistant-model', 'llama3.3');
	// Where the organization's text will go, before it is turned on.
	expect(screen.getByTestId('admin-assistant-goes-to').textContent).toContain('ollama:11434');
	await fireEvent.click(button('admin-assistant-save'));
	await screen.findByTestId('admin-assistant-saved');
	expect(sent()).toEqual({
		enabled: true,
		api_style: 'openai',
		base_url: 'http://ollama:11434/v1',
		model: 'llama3.3',
		protected_files: 'block'
	});
	expect(aiAssistant.enabled).toBe(true);
});

// The key is write-only: the three things a person can mean by the field
// have to reach the server as three different documents.
it('keeps a stored key unless a new one is typed or it is removed', async () => {
	const stored = {
		enabled: true,
		base_url: 'https://api.example.com/v1',
		model: 'm',
		has_api_key: true
	};
	await show(stored);
	expect(field('admin-assistant-key').value).toBe('');

	await type('admin-assistant-model', 'm2');
	await fireEvent.click(button('admin-assistant-save'));
	await waitFor(() => expect(save).toHaveBeenCalledTimes(1));
	expect('api_key' in sent()).toBe(false);
});

it('sends a typed key, and an empty one to remove it', async () => {
	await show({
		enabled: true,
		base_url: 'https://api.example.com/v1',
		model: 'm',
		has_api_key: true
	});
	await type('admin-assistant-key', 'sk-new');
	await fireEvent.click(button('admin-assistant-save'));
	await waitFor(() => expect(save).toHaveBeenCalledTimes(1));
	expect(sent().api_key).toBe('sk-new');
	// It is not kept in the page once it is stored.
	await waitFor(() => expect(field('admin-assistant-key').value).toBe(''));

	await fireEvent.click(field('admin-assistant-remove-key'));
	await fireEvent.click(button('admin-assistant-save'));
	await waitFor(() => expect(save).toHaveBeenCalledTimes(2));
	expect(sent().api_key).toBe('');
});

it('shows a refusal and keeps what was typed', async () => {
	await show();
	save.mockRejectedValue(
		new ApiError(
			400,
			'',
			'/api/admin/tenant/ai-assistant',
			'InvalidInput',
			'This address cannot be used.'
		)
	);
	await fireEvent.click(field('admin-assistant-checkbox'));
	await type('admin-assistant-address', 'http://10.0.0.5/v1');
	await type('admin-assistant-model', 'm');
	await fireEvent.click(button('admin-assistant-save'));
	const error = await screen.findByTestId('admin-assistant-error');
	expect(error.textContent).toContain('cannot be used');
	expect(field('admin-assistant-address').value).toBe('http://10.0.0.5/v1');
	expect(aiAssistant.enabled).toBe(false);
});

it('names the addresses the operator allowed on the own network', async () => {
	await show({ local_addresses: ['http://ollama:11434'] });
	expect(screen.getByText(/http:\/\/ollama:11434/)).toBeTruthy();
});

it('says so when the operator has switched the assistant off', async () => {
	await show({ available: false });
	expect(screen.getByTestId('admin-assistant-unavailable')).toBeTruthy();
});

// The test is of what is STORED. With unsaved changes it would report on
// a model other than the one in the form.
it('tests the saved model only, and words the outcome', async () => {
	await show({ enabled: true, base_url: 'https://api.example.com/v1', model: 'm' });
	test.mockResolvedValue({ ok: false, reason: 'unauthorized' });
	await fireEvent.click(button('admin-assistant-test'));
	expect((await screen.findByTestId('admin-assistant-tested')).textContent).toContain('key');

	test.mockResolvedValue({ ok: true, reason: null });
	await fireEvent.click(button('admin-assistant-test'));
	await waitFor(() =>
		expect(screen.getByTestId('admin-assistant-tested').textContent).toContain('answered')
	);

	await type('admin-assistant-model', 'other');
	expect(button('admin-assistant-test').disabled).toBe(true);
});
