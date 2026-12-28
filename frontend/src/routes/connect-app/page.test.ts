import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest';
import { render, screen, fireEvent, waitFor } from '@testing-library/svelte';

const { goto, pageState } = vi.hoisted(() => ({
	goto: vi.fn(),
	pageState: { url: new URL('http://localhost/connect-app') } as { url: URL }
}));
vi.mock('$app/navigation', () => ({ goto }));
vi.mock('$app/state', () => ({ page: pageState }));
vi.mock('$lib/api/endpoints/aiConnector', async (original) => ({
	...(await original<typeof import('$lib/api/endpoints/aiConnector')>()),
	fetchAiSignInRequest: vi.fn(),
	answerAiSignInRequest: vi.fn()
}));

import { ApiError } from '$lib/api/client';
import {
	answerAiSignInRequest,
	fetchAiSignInRequest,
	type AiSignInRequestDto
} from '$lib/api/endpoints/aiConnector';
import { session } from '$lib/stores/session.svelte';
import ConnectAppPage from './+page.svelte';

const fetchRequest = vi.mocked(fetchAiSignInRequest);
const sendAnswer = vi.mocked(answerAiSignInRequest);

const BACK = 'https://claude.ai/cb?code=abc&state=x';

function request(over: Partial<AiSignInRequestDto> = {}): AiSignInRequestDto {
	return {
		app_name: 'Claude',
		app_host: 'claude.ai',
		publisher_host: 'claude.ai',
		expires_in_secs: 600,
		...over
	};
}

/** A refusal as the server words it. */
function refusal(status: number, type?: string) {
	return new ApiError(status, 'Refused', '/api/ai-connector/requests/ab12', type, 'server text');
}

function open(query: string) {
	pageState.url = new URL(`http://localhost/connect-app${query}`);
	return render(ConnectAppPage);
}

function signIn(over: Record<string, unknown> = {}) {
	session.me = {
		full: {
			user: { id: 'u1', username: 'ada', email: 'ada@org.example', is_external: false, ...over }
		}
	} as never;
}

/** What an element says, as a person reads it: line breaks are not text. */
function text(el: Element): string {
	return (el.textContent ?? '').replace(/\s+/g, ' ').trim();
}

const allow = () => screen.findByTestId<HTMLButtonElement>('connect-app-allow-btn');
const cancel = () => screen.getByTestId<HTMLButtonElement>('connect-app-cancel-btn');
const notice = () => screen.findByTestId('connect-app-notice');

// jsdom cannot navigate, and its `assign` cannot be spied on in place.
const realLocation = window.location;
const assign = vi.fn();

beforeEach(() => {
	vi.resetAllMocks();
	fetchRequest.mockResolvedValue(request());
	sendAnswer.mockResolvedValue(BACK);
	Object.defineProperty(window, 'location', {
		configurable: true,
		value: { ...realLocation, assign }
	});
	session.loaded = true;
	signIn();
});

afterEach(() => {
	Object.defineProperty(window, 'location', { configurable: true, value: realLocation });
	session.me = null;
});

describe('the question', () => {
	it('names the app, where the answer goes, and who is signed in', async () => {
		open('?flow=ab12');
		expect(text(await screen.findByTestId('connect-app-name'))).toBe('Claude');
		expect(fetchRequest).toHaveBeenCalledWith('ab12');
		// The name is a claim, and is introduced as one.
		screen.getByText('The app calls itself');
		expect(text(screen.getByTestId('connect-app-host'))).toBe('claude.ai');
		expect(text(screen.getByTestId('connect-app-who'))).toContain('signed in as ada');
		expect(text(screen.getByTestId('connect-app-deadline'))).toMatch(/^Expires in \d+:\d\d$/);
		screen.getByText('Change, delete or share anything');
		screen.getByText('Read files shared with you for viewing only');
		const manage = screen.getByTestId('connect-app-manage-link');
		expect(manage.getAttribute('href')).toBe('/profile/ai-apps');
	});

	it('cautions about a name nobody published, and only then', async () => {
		fetchRequest.mockResolvedValue(request({ publisher_host: null, app_host: 'localhost' }));
		open('?flow=ab12');
		expect(text(await screen.findByTestId('connect-app-unchecked'))).toContain(
			'OxiNimbus cannot check this name.'
		);
		expect(text(screen.getByTestId('connect-app-host'))).toBe('an app on this computer');
	});

	it('gives no caution for a published name', async () => {
		open('?flow=ab12');
		await allow();
		expect(screen.queryByTestId('connect-app-unchecked')).toBeNull();
		expect(screen.queryByTestId('connect-app-publisher')).toBeNull();
	});

	it('shows a publisher that is not where the answer goes', async () => {
		fetchRequest.mockResolvedValue(request({ app_host: 'localhost' }));
		open('?flow=ab12');
		expect(text(await screen.findByTestId('connect-app-publisher'))).toBe('claude.ai');
		expect(screen.queryByTestId('connect-app-unchecked')).toBeNull();
	});

	it('never puts the focus on Allow', async () => {
		open('?flow=ab12');
		const button = await allow();
		expect(document.activeElement).not.toBe(button);
		expect(sendAnswer).not.toHaveBeenCalled();
	});

	it('is withdrawn when the time is up', async () => {
		fetchRequest.mockResolvedValue(request({ expires_in_secs: 0 }));
		open('?flow=ab12');
		// The clock looks at the time once a second.
		await waitFor(
			() => expect(text(screen.getByTestId('connect-app-notice'))).toContain('no longer open'),
			{ timeout: 3000 }
		);
		expect(screen.queryByTestId('connect-app-allow-btn')).toBeNull();
	});
});

describe('the answer', () => {
	it('Allow goes where the server says', async () => {
		open('?flow=ab12');
		await fireEvent.click(await allow());
		await waitFor(() => expect(assign).toHaveBeenCalledWith(BACK));
		expect(sendAnswer).toHaveBeenCalledWith('ab12', true);
		expect(text(await screen.findByTestId('connect-app-leaving'))).toBe(
			'Going back to Claude… You can close this page if nothing happens.'
		);
		expect(screen.queryByTestId('connect-app-allow-btn')).toBeNull();
	});

	// The app is waiting: it hears a no as well, rather than nothing.
	it('Cancel sends the no, and goes back to the app too', async () => {
		sendAnswer.mockResolvedValue('https://claude.ai/cb?error=access_denied');
		open('?flow=ab12');
		await allow();
		await fireEvent.click(cancel());
		await waitFor(() =>
			expect(assign).toHaveBeenCalledWith('https://claude.ai/cb?error=access_denied')
		);
		expect(sendAnswer).toHaveBeenCalledWith('ab12', false);
	});

	it('is given once, however often a button is pressed', async () => {
		let done!: (address: string) => void;
		sendAnswer.mockReturnValue(new Promise((r) => (done = r)));
		open('?flow=ab12');
		const button = await allow();
		// Both before the page is drawn again with the buttons disabled.
		button.click();
		button.click();
		cancel().click();
		await waitFor(() => expect(button.disabled).toBe(true));
		expect(cancel().disabled).toBe(true);
		done(BACK);
		await waitFor(() => expect(assign).toHaveBeenCalledTimes(1));
		expect(sendAnswer).toHaveBeenCalledTimes(1);
	});

	// Found in review: an answer that took long still moved the browser, away
	// from whatever page the person had gone to in the meantime.
	it('does not take along somebody who left before it was through', async () => {
		let done!: (address: string) => void;
		sendAnswer.mockReturnValue(new Promise((r) => (done = r)));
		const { unmount } = open('?flow=ab12');
		await fireEvent.click(await allow());
		unmount();
		done(BACK);
		await new Promise((r) => setTimeout(r));
		expect(assign).not.toHaveBeenCalled();
	});

	// The server keeps the request open for this one: the person makes room
	// in another tab and presses Allow again.
	it('keeps the question when there are too many connections', async () => {
		sendAnswer.mockRejectedValueOnce(refusal(409, 'AiTooManyConnections'));
		open('?flow=ab12');
		await fireEvent.click(await allow());
		const full = await screen.findByTestId('connect-app-too-many');
		expect(full.getAttribute('role')).toBe('alert');
		expect(full.querySelector('a')?.getAttribute('href')).toBe('/profile/ai-apps');
		expect(full.querySelector('a')?.target).toBe('_blank');

		await waitFor(async () => expect((await allow()).disabled).toBe(false));
		await fireEvent.click(await allow());
		await waitFor(() => expect(assign).toHaveBeenCalledWith(BACK));
	});

	it('that comes too late says so', async () => {
		sendAnswer.mockRejectedValue(refusal(404, 'AiRequestGone'));
		open('?flow=ab12');
		await fireEvent.click(await allow());
		expect(text(await notice())).toContain('no longer open');
		expect(assign).not.toHaveBeenCalled();
	});
});

describe('refusals', () => {
	const REFUSALS: [string, number, string | undefined, string, boolean][] = [
		['off', 404, 'AiConnectorOff', 'AI apps are turned off here', false],
		['gone', 404, 'AiRequestGone', 'This request is no longer open', false],
		['other browser', 409, 'AiRequestOtherBrowser', 'started in another browser', false],
		['not allowed', 403, 'AiAppNotAllowed', 'Your organization does not allow this app', false],
		['unreadable', 502, 'AiAppUnreadable', 'This app could not be checked', true],
		['guest', 403, 'Forbidden', 'Guests cannot connect AI apps', false],
		['anything else', 500, undefined, 'That did not work', true]
	];

	it.each(REFUSALS)('%s has its own text', async (_, status, type, wanted, retry) => {
		fetchRequest.mockRejectedValue(refusal(status, type));
		open('?flow=ab12');
		const said = await notice();
		expect(text(said)).toContain(wanted);
		expect(text(said)).not.toContain('server text');
		expect(said.getAttribute('role')).toBe('alert');
		expect(screen.queryByTestId('connect-app-allow-btn')).toBeNull();
		expect(screen.queryByTestId('connect-app-retry-btn') !== null).toBe(retry);
	});

	// A 403 also means that this network is not allowed in. That is not the
	// person's kind of account.
	it('does not call a member a guest', async () => {
		fetchRequest.mockRejectedValue(refusal(403, 'NetworkNotAllowed'));
		open('?flow=ab12');
		expect(text(await notice())).toContain('That did not work');
	});

	it('Try again asks the server again', async () => {
		fetchRequest.mockRejectedValueOnce(new Error('network'));
		open('?flow=ab12');
		await fireEvent.click(await screen.findByTestId('connect-app-retry-btn'));
		await allow();
		expect(fetchRequest).toHaveBeenCalledTimes(2);
	});
});

describe('without a request to answer', () => {
	it.each(['?flow=', '?flow=../../admin', '?flow=ab12%2Fapprove'])(
		'treats %s as gone and asks nothing',
		async (query) => {
			open(query);
			expect(text(await notice())).toContain('This request is no longer open');
			expect(fetchRequest).not.toHaveBeenCalled();
			expect(goto).not.toHaveBeenCalled();
		}
	);

	it('has the person sign in first, and keeps the request', async () => {
		session.me = null;
		open('?flow=ab12');
		await waitFor(() =>
			expect(goto).toHaveBeenCalledWith('/login?flow=ab12', { replaceState: true })
		);
		expect(fetchRequest).not.toHaveBeenCalled();
	});

	it('explains itself when opened by hand', async () => {
		open('');
		expect(text(await notice())).toContain('This page opens from an AI app');
		expect(fetchRequest).not.toHaveBeenCalled();
	});

	const PROBLEMS: [string, string][] = [
		['unknown_app', 'OxiNimbus does not know this app'],
		['address_not_listed', 'OxiNimbus stopped this request'],
		['bad_request', 'The request was not complete'],
		['busy', 'Too many requests at the moment'],
		['off', 'AI apps are turned off here']
	];

	it.each(PROBLEMS)('explains the problem %s to somebody signed out', async (code, wanted) => {
		session.me = null;
		open(`?problem=${code}`);
		expect(text(await notice())).toContain(wanted);
		expect(goto).not.toHaveBeenCalled();
		expect(fetchRequest).not.toHaveBeenCalled();
	});

	// Anybody can write this address, so what is in it must not become a
	// sentence in OxiNimbus's name.
	it('does not repeat a code it does not know', async () => {
		session.me = null;
		open('?problem=Call%20555-0100%20to%20unlock');
		expect(text(await notice())).toContain('The AI app could not be connected');
		expect(text(document.body)).not.toContain('555-0100');
	});
});
