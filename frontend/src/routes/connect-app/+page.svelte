<script lang="ts">
	/**
	 * "May this AI app read your files?" (`?flow=`), and why a request could
	 * not even be kept (`?problem=`).
	 *
	 * An AI app sends the browser to the server, the server sends it to
	 * `/login`, and that ends here. What an app says about itself is its own
	 * claim; only where the answer goes is certain. The page keeps the two
	 * apart. Design: `docs/architecture/ai-connector.md`.
	 */
	import '$lib/styles/ported/auth.css';
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	import { onDestroy, onMount } from 'svelte';
	import { ApiError } from '$lib/api/client';
	import {
		THIS_COMPUTER,
		answerAiSignInRequest,
		fetchAiSignInRequest,
		type AiSignInRequestDto
	} from '$lib/api/endpoints/aiConnector';
	import BrandLogo from '$lib/components/BrandLogo.svelte';
	import { useCountdown } from '$lib/composables/useCountdown.svelte';
	import { t } from '$lib/i18n/index.svelte';
	import Icon from '$lib/icons/Icon.svelte';
	import { session } from '$lib/stores/session.svelte';

	/** Why there is nothing to say yes to. */
	type Refusal =
		| 'off'
		| 'gone'
		| 'other_browser'
		| 'not_allowed'
		| 'unreadable'
		| 'guest'
		| 'other';

	interface Notice {
		title: string;
		text: string;
		/** Whether asking the server again can help. */
		retry?: boolean;
	}

	const problem = $derived(page.url.searchParams.get('problem'));
	const flow = $derived(page.url.searchParams.get('flow'));

	let request = $state<AiSignInRequestDto | null>(null);
	let refusal = $state<Refusal | null>(null);
	/** The account is full. The request stays open, so this keeps the form. */
	let tooMany = $state(false);
	let answering = $state(false);
	/** The browser is on its way back to the app. */
	let leaving = $state(false);
	const clock = useCountdown();
	/** The person went elsewhere: a late answer must not take them along. */
	let left = false;
	onDestroy(() => (left = true));

	const notice = $derived.by<Notice | null>(() => {
		if (problem !== null) return problemNotice(problem);
		if (flow === null) {
			return {
				title: t('connect_app.start_title', 'This page opens from an AI app'),
				text: t(
					'connect_app.start_text',
					'To connect one, start in the app. Give it the address you find in your profile under AI apps, and it brings you here.'
				)
			};
		}
		if (refusal) return refusalNotice(refusal);
		if (clock.expired && !answering && !leaving) return refusalNotice('gone');
		return null;
	});

	const heading = $derived(
		notice?.title ??
			(request && !leaving
				? t('connect_app.ask', 'Let this AI app read your files?')
				: t('connect_app.title', 'Connect an AI app'))
	);

	const answerGoesTo = $derived(request ? placeOf(request.app_host) : '');

	/** A host as people know it. */
	function placeOf(host: string): string {
		return host === THIS_COMPUTER
			? t('connect_app.this_computer', 'an app on this computer')
			: host;
	}

	/** The server's codes. An unknown one is never shown as it came. */
	function problemNotice(code: string): Notice {
		switch (code) {
			case 'unknown_app':
				return {
					title: t('connect_app.unknown_app_title', 'OxiNimbus does not know this app'),
					text: t(
						'connect_app.unknown_app_text',
						'Nothing was connected. In the app, remove its connection to OxiNimbus and add it again.'
					)
				};
			case 'address_not_listed':
				return {
					title: t('connect_app.address_not_listed_title', 'OxiNimbus stopped this request'),
					text: t(
						'connect_app.address_not_listed_text',
						'The answer would have gone to an address the app did not name as its own. Nothing was connected. If you did not start this yourself, close this page. Otherwise, start again from the app.'
					)
				};
			case 'bad_request':
				return {
					title: t('connect_app.bad_request_title', 'The request was not complete'),
					text: t(
						'connect_app.bad_request_text',
						'Nothing was connected. Start again from the app. If it happens again, look for a newer version of the app.'
					)
				};
			case 'busy':
				return {
					title: t('connect_app.busy_title', 'Too many requests at the moment'),
					text: t(
						'connect_app.busy_text',
						'Nothing was connected. Wait a few minutes, then start again from the app.'
					)
				};
			case 'off':
				return refusalNotice('off');
			default:
				return {
					title: t('connect_app.problem_title', 'The AI app could not be connected'),
					text: t('connect_app.problem_text', 'Go back to the app and start again from there.')
				};
		}
	}

	function refusalNotice(why: Refusal): Notice {
		switch (why) {
			case 'off':
				return {
					title: t('connect_app.off_title', 'AI apps are turned off here'),
					text: t(
						'connect_app.off_text',
						'Nothing was connected. If you need this, ask an administrator to turn AI apps on.'
					)
				};
			case 'gone':
				return {
					title: t('connect_app.gone_title', 'This request is no longer open'),
					text: t(
						'connect_app.gone_text',
						'It was answered already, or it waited too long. Go back to the app and start again from there.'
					)
				};
			case 'other_browser':
				return {
					title: t('connect_app.other_browser_title', 'This request started in another browser'),
					text: t(
						'connect_app.other_browser_text',
						'Open it in the browser where it started, or start again from the app and stay in one browser. If you did not start it yourself, close this page.'
					)
				};
			case 'not_allowed':
				return {
					title: t('connect_app.not_allowed_title', 'Your organization does not allow this app'),
					text: t(
						'connect_app.not_allowed_text',
						'Nothing was connected. If you need this app, ask an administrator to allow it.'
					)
				};
			case 'unreadable':
				return {
					title: t('connect_app.unreadable_title', 'This app could not be checked'),
					text: t(
						'connect_app.unreadable_text',
						'OxiNimbus could not read what the app says about itself, so nothing was connected. Try again in a few minutes.'
					),
					retry: true
				};
			case 'guest':
				return {
					title: t('connect_app.guest_title', 'Guests cannot connect AI apps'),
					text: t(
						'connect_app.guest_text',
						'You are signed in with a guest account, so nothing was connected. If you also have an account of your own here, start again from the app and sign in with that one.'
					)
				};
			default:
				return {
					title: t('connect_app.error_title', 'That did not work'),
					text: t(
						'connect_app.error_text',
						'OxiNimbus could not finish this. Check your connection, then try again.'
					),
					retry: true
				};
		}
	}

	function refusalOf(e: unknown): Refusal {
		if (!(e instanceof ApiError)) return 'other';
		switch (e.errorType) {
			case 'AiConnectorOff':
				return 'off';
			case 'AiRequestGone':
				return 'gone';
			case 'AiRequestOtherBrowser':
				return 'other_browser';
			case 'AiAppNotAllowed':
				return 'not_allowed';
			case 'AiAppUnreadable':
				return 'unreadable';
			default:
				// Guests are turned away before the connector is asked, with
				// the type every door for members only answers.
				return e.status === 403 && (session.isExternalUser || e.errorType === 'Forbidden')
					? 'guest'
					: 'other';
		}
	}

	async function load() {
		refusal = null;
		request = null;
		// It becomes part of an address, so nothing but what the server makes.
		if (!flow || !/^[0-9a-f]+$/i.test(flow)) {
			refusal = 'gone';
			return;
		}
		await session.load();
		if (left) return;
		if (!session.isAuthenticated) {
			await goto(resolve(`/login?flow=${flow}`), { replaceState: true });
			return;
		}
		try {
			const asked = await fetchAiSignInRequest(flow);
			clock.start(asked.expires_in_secs);
			request = asked;
		} catch (e) {
			refusal = refusalOf(e);
		}
	}

	onMount(() => {
		if (problem === null && flow !== null) void load();
	});

	async function answer(allow: boolean) {
		// Also here, not only on the buttons: a second click can come before
		// they are drawn disabled.
		if (answering || !flow) return;
		answering = true;
		tooMany = false;
		try {
			const address = await answerAiSignInRequest(flow, allow);
			if (left) return;
			leaving = true;
			window.location.assign(address);
		} catch (e) {
			if (e instanceof ApiError && e.errorType === 'AiTooManyConnections') tooMany = true;
			else refusal = refusalOf(e);
			answering = false;
		}
	}
</script>

<svelte:head><title>{t('connect_app.title', 'Connect an AI app')} · OxiNimbus</title></svelte:head>

<!--
	In a new tab: leaving this page would leave the app waiting for an answer.
-->
{#snippet aiAppsLink()}
	<a
		href={resolve('/profile/ai-apps')}
		target="_blank"
		rel="noopener"
		data-testid="connect-app-manage-link"
	>
		{t('connect_app.manage', 'Profile > AI apps')}
	</a>
{/snippet}

<main class="auth-container">
	<div class="auth-panel">
		<div class="auth-logo">
			<div class="auth-logo-icon">
				<BrandLogo width={48} />
			</div>
			<div class="auth-logo-text"><span class="brand-oxi">Oxi</span>Nimbus</div>
		</div>

		{#if notice}
			<div
				role={flow === null && problem === null ? undefined : 'alert'}
				data-testid="connect-app-notice"
			>
				<h1 class="auth-title">{heading}</h1>
				<p class="connect-app__text">{notice.text}</p>
			</div>
			{#if notice.retry}
				<button
					type="button"
					class="auth-button"
					data-testid="connect-app-retry-btn"
					onclick={() => void load()}
				>
					{t('common.retry', 'Try Again')}
				</button>
			{/if}
		{:else}
			<h1 class="auth-title">{heading}</h1>

			{#if leaving && request}
				<p class="connect-app__text" role="status" data-testid="connect-app-leaving">
					{t(
						'connect_app.leaving',
						{ app: request.app_name },
						'Going back to {{app}}… You can close this page if nothing happens.'
					)}
				</p>
			{:else if request}
				<dl class="connect-app__facts">
					<div>
						<dt>{t('connect_app.name', 'The app calls itself')}</dt>
						<dd data-testid="connect-app-name"><bdi>{request.app_name}</bdi></dd>
					</div>
					<div>
						<dt>{t('connect_app.answer_to', 'Your answer goes to')}</dt>
						<dd data-testid="connect-app-host">{answerGoesTo}</dd>
					</div>
					{#if request.publisher_host && request.publisher_host !== request.app_host}
						<div>
							<dt>{t('connect_app.publisher', 'Information about the app comes from')}</dt>
							<dd data-testid="connect-app-publisher">{placeOf(request.publisher_host)}</dd>
						</div>
					{/if}
				</dl>

				{#if !request.publisher_host}
					<p class="connect-app__caution" data-testid="connect-app-unchecked">
						<Icon name="exclamation-triangle" />
						<span>
							{t(
								'connect_app.unchecked',
								'OxiNimbus cannot check this name. Continue only if you just started this yourself.'
							)}
						</span>
					</p>
				{/if}

				<h2 class="connect-app__heading">{t('connect_app.can', 'The app will be able to')}</h2>
				<ul class="connect-app__list">
					<li>
						<Icon name="check" />
						<span>{t('connect_app.can_find', 'Find the files and folders you can open')}</span>
					</li>
					<li>
						<Icon name="check" />
						<span>{t('connect_app.can_read', 'Read the text in those files')}</span>
					</li>
				</ul>

				<h2 class="connect-app__heading">
					{t('connect_app.cannot', 'The app will not be able to')}
				</h2>
				<ul class="connect-app__list">
					<li>
						<Icon name="ban" />
						<span>{t('connect_app.cannot_change', 'Change, delete or share anything')}</span>
					</li>
					<li>
						<Icon name="ban" />
						<span>
							{t('connect_app.cannot_view_only', 'Read files shared with you for viewing only')}
						</span>
					</li>
				</ul>

				<p class="connect-app__text">
					{t('connect_app.sent', 'What the app reads is sent to whoever runs the AI behind it.')}
				</p>
				<p class="connect-app__text">
					{t('connect_app.end_it', 'You can disconnect the app at any time under:')}
					{@render aiAppsLink()}
				</p>

				<div class="connect-app__who" data-testid="connect-app-who">
					<p>
						{t('login.signed_in_as', 'You are signed in as')}
						<strong>{session.user?.username || session.user?.email}</strong>
						{#if session.user?.username && session.user.email}
							<span>({session.user.email})</span>
						{/if}
					</p>
					<p data-testid="connect-app-deadline">
						{t('nextcloud.grant_expires_in', 'Expires in')}
						<span class="connect-app__clock">{clock.label}</span>
					</p>
				</div>

				{#if tooMany}
					<p class="connect-app__caution" role="alert" data-testid="connect-app-too-many">
						<Icon name="exclamation-triangle" />
						<span>
							{t(
								'connect_app.too_many',
								'You have as many AI connections as one person can have. Remove one you no longer use, then come back and press Allow again. You find them under:'
							)}
							{@render aiAppsLink()}
						</span>
					</p>
				{/if}

				<div class="connect-app__decide">
					<button
						type="button"
						class="auth-button auth-button-secondary"
						data-testid="connect-app-cancel-btn"
						disabled={answering}
						onclick={() => void answer(false)}
					>
						{t('common.cancel', 'Cancel')}
					</button>
					<button
						type="button"
						class="auth-button"
						data-testid="connect-app-allow-btn"
						disabled={answering}
						onclick={() => void answer(true)}
					>
						{t('connect_app.allow', 'Allow')}
					</button>
				</div>
			{:else}
				<p class="connect-app__text" role="status">{t('common.loading', 'Loading…')}</p>
			{/if}
		{/if}
	</div>
</main>

<style>
	/* The page itself never scrolls (`base/reset.css`), so this does. As a
	   block: centred the flex way, a panel taller than the window has its top
	   out of reach. Same as the Nextcloud grant page. */
	.auth-container {
		display: block;
		padding: var(--space-6) var(--space-4);
		overflow-y: auto;
	}

	.auth-panel {
		width: 520px;
		max-width: 100%;
	}

	.auth-title {
		margin-bottom: var(--space-5);
	}

	.connect-app__text {
		margin: 0 0 var(--space-5);
		color: var(--color-text-secondary);
	}

	.connect-app__facts,
	.connect-app__heading,
	.connect-app__list,
	.connect-app__facts ~ .connect-app__text,
	.connect-app__caution,
	.connect-app__who {
		text-align: start;
	}

	.connect-app__facts {
		display: flex;
		flex-direction: column;
		gap: var(--space-3);
		margin: 0 0 var(--space-5);
		padding: var(--space-4);
		border: 1px solid var(--color-border);
		border-radius: var(--radius-md);
		background: var(--color-bg-muted);
	}

	.connect-app__facts dt {
		color: var(--color-text-secondary);
		font-size: var(--text-sm);
	}

	/* An app picks its own name, and a host can be long. */
	.connect-app__facts dd {
		margin: 0;
		color: var(--color-text-heading);
		font-size: var(--text-md);
		font-weight: var(--weight-semibold);
		overflow-wrap: anywhere;
	}

	.connect-app__caution {
		display: flex;
		gap: var(--space-2);
		align-items: baseline;
		margin: 0 0 var(--space-5);
		padding: var(--space-3);
		border-radius: var(--radius-md);
		background: var(--color-warning-bg);
		color: var(--color-warning-text);
	}

	/* A flex row squeezes an icon beside long text to a dot. */
	.connect-app__caution :global(.oxi-icon),
	.connect-app__list :global(.oxi-icon) {
		flex: none;
	}

	.connect-app__caution a {
		color: inherit;
		text-decoration: underline;
	}

	.connect-app__heading {
		margin: 0 0 var(--space-2);
		color: var(--color-text-heading);
		font-size: var(--text-base);
		font-weight: var(--weight-semibold);
	}

	.connect-app__list {
		display: flex;
		flex-direction: column;
		gap: var(--space-1-5);
		margin: 0 0 var(--space-5);
		padding: 0;
		color: var(--color-text);
		list-style: none;
	}

	.connect-app__list li {
		display: flex;
		gap: var(--space-2);
		align-items: baseline;
	}

	.connect-app__text a {
		color: var(--color-accent-text);
		text-decoration: underline;
	}

	.connect-app__who {
		display: flex;
		flex-wrap: wrap;
		gap: var(--space-1) var(--space-4);
		justify-content: space-between;
		margin: 0 0 var(--space-4);
		padding-top: var(--space-4);
		border-top: 1px solid var(--color-border);
		color: var(--color-text-secondary);
		font-size: var(--text-sm);
		overflow-wrap: anywhere;
	}

	.connect-app__who strong {
		color: var(--color-text-heading);
	}

	/* Same-width figures, so the line does not move every second. */
	.connect-app__clock {
		font-variant-numeric: tabular-nums;
		font-weight: var(--weight-bold);
	}

	.connect-app__decide {
		display: flex;
		flex-wrap: wrap;
		gap: var(--space-3);
	}

	.connect-app__decide .auth-button {
		flex: 1 1 10rem;
		width: auto;
		margin-top: 0;
	}
</style>
