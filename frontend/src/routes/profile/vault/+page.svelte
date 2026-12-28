<script lang="ts">
	/**
	 * My Profile → Vault key: set up the key that will lock a person's
	 * vaults, open it, change its passphrase, and get back in with the
	 * recovery phrase.
	 *
	 * Everything secret happens in the vault worker; this page only moves
	 * a passphrase into it and shows the recovery phrase it hands back,
	 * once. Nobody else can reset either of the two, which is the point
	 * and is said on the page before anything is made.
	 * Design: `docs/architecture/vault-keys.md`.
	 */
	import { onDestroy, onMount } from 'svelte';
	import { ApiError } from '$lib/api/client';
	import Button from '$lib/components/Button.svelte';
	import ContentSection from '$lib/components/ContentSection.svelte';
	import { useAsyncAction } from '$lib/composables/useAsyncAction.svelte';
	import { t } from '$lib/i18n/index.svelte';
	import { serverConfig } from '$lib/stores/serverConfig.svelte';
	import { session } from '$lib/stores/session.svelte';
	import { ui } from '$lib/stores/ui.svelte';
	import { vault } from '$lib/stores/vault.svelte';
	import { formatDate } from '$lib/utils/display';
	import { errorMessage } from '$lib/utils/errors';
	import { CHECK_WORDS, checkWordsMatch, pickCheckPositions } from '$lib/vault/recoveryCheck';
	import { VaultError } from '$lib/vault/vaultErrors';

	/** The same floor the worker and the tests hold: `MIN_PASSPHRASE_LENGTH`. */
	const MIN_LENGTH = 12;

	type Step =
		| 'home'
		/** The recovery phrase is on screen. */
		| 'sheet'
		/** Typing some of its words back. */
		| 'check'
		| 'recover'
		| 'change'
		| 'new-phrase';

	let step = $state<Step>('home');
	let loadError = $state<string | null>(null);

	/** On screen for as long as its step lasts, and no longer. */
	let phrase = $state('');
	/** Whether the phrase on screen belongs to a first key set or replaces an old phrase. */
	let phraseIsFirst = $state(true);
	let positions = $state<number[]>([]);
	let typed = $state<string[]>([]);

	let passphrase = $state('');
	let repeat = $state('');
	let current = $state('');
	let recoveryInput = $state('');

	const action = useAsyncAction(message);
	const words = $derived(phrase ? phrase.split(' ') : []);

	function message(e: unknown): string {
		if (e instanceof VaultError) {
			switch (e.code) {
				case 'wrong_secret':
					return step === 'recover'
						? t(
								'profile.vault.err_wrong_phrase',
								'That recovery phrase does not open your vault key.'
							)
						: t('profile.vault.err_wrong_passphrase', 'That passphrase is not right.');
				case 'invalid_phrase':
					return t(
						'profile.vault.err_invalid_phrase',
						'That is not a complete recovery phrase. It has 24 words. Check each one against your sheet.'
					);
				case 'weak_passphrase':
					return t(
						'profile.vault.err_short',
						{ min: MIN_LENGTH },
						'Use at least {{min}} characters.'
					);
				case 'tampered':
					return t(
						'profile.vault.err_tampered',
						'The key stored for your account has been altered or damaged, so it was not opened. Tell your administrator.'
					);
				case 'unsupported':
					return t(
						'profile.vault.err_unsupported',
						'Your vault key was made by a newer version of OxiNimbus. Reload the page and try again.'
					);
				case 'browser_unsupported':
					return t(
						'profile.vault.err_browser',
						'This browser cannot open a vault key. Use a current version of Firefox, Chrome, Edge or Safari.'
					);
				default:
					return t('profile.vault.err_failed', 'That did not work. Reload the page and try again.');
			}
		}
		if (e instanceof ApiError && e.status === 409) {
			return t(
				'profile.vault.err_exists',
				'A vault key was already set up for your account, in another tab or on another device. Reload the page.'
			);
		}
		if (e instanceof ApiError && e.status === 403) {
			return t(
				'profile.vault.err_refused',
				'The server did not accept the change. Reload the page and try again.'
			);
		}
		return errorMessage(e);
	}

	async function load() {
		loadError = null;
		try {
			if (!session.loaded) await session.load();
			if (session.user) await vault.load(session.user.id);
		} catch (e) {
			loadError = errorMessage(e);
		}
	}

	onMount(load);

	function clearSecrets() {
		passphrase = '';
		repeat = '';
		current = '';
		recoveryInput = '';
		phrase = '';
		positions = [];
		typed = [];
	}

	function go(to: Step) {
		action.clearError();
		clearSecrets();
		step = to;
	}

	/** Leaving the page with an unfinished key set throws it away. */
	onDestroy(() => {
		if (phrase && phraseIsFirst) void vault.cancelSetup().catch(() => {});
		else vault.cancelNewRecoveryPhrase();
	});

	const newPassphraseProblem = $derived(
		passphrase.normalize('NFKC').length < MIN_LENGTH
			? t('profile.vault.err_short', { min: MIN_LENGTH }, 'Use at least {{min}} characters.')
			: passphrase !== repeat
				? t('profile.vault.err_mismatch', 'The two passphrases are not the same.')
				: null
	);

	function showPhrase(made: string, first: boolean) {
		passphrase = '';
		repeat = '';
		current = '';
		phrase = made;
		phraseIsFirst = first;
		step = 'sheet';
	}

	async function startSetup(e: SubmitEvent) {
		e.preventDefault();
		if (newPassphraseProblem) return;
		const chosen = passphrase;
		await action.run(async () => showPhrase(await vault.beginSetup(chosen), true));
	}

	function startCheck() {
		positions = pickCheckPositions(words.length);
		typed = positions.map(() => '');
		action.clearError();
		step = 'check';
	}

	const checkPasses = $derived(
		typed.length === CHECK_WORDS && checkWordsMatch(phrase, positions, typed)
	);

	async function finishPhrase(e: SubmitEvent) {
		e.preventDefault();
		if (!checkPasses) return;
		const first = phraseIsFirst;
		const done = await action.run(() =>
			first ? vault.finishSetup() : vault.finishNewRecoveryPhrase()
		);
		if (!done) return;
		go('home');
		ui.notify(
			first
				? t('profile.vault.setup_done', 'Your vault key is set up.')
				: t(
						'profile.vault.new_phrase_done',
						'Your new recovery phrase is in use. The old one no longer works.'
					),
			'success'
		);
	}

	async function dropPhrase() {
		if (phraseIsFirst) await vault.cancelSetup().catch(() => {});
		else vault.cancelNewRecoveryPhrase();
		go('home');
	}

	async function unlock(e: SubmitEvent) {
		e.preventDefault();
		const given = current;
		if (await action.run(() => vault.unlock(given))) clearSecrets();
	}

	async function recover(e: SubmitEvent) {
		e.preventDefault();
		if (newPassphraseProblem) return;
		const [given, chosen] = [recoveryInput, passphrase];
		if (!(await action.run(() => vault.recover(given, chosen)))) return;
		go('home');
		ui.notify(
			t('profile.vault.recover_done', 'Your vault key is open and has a new passphrase.'),
			'success'
		);
	}

	async function changePassphrase(e: SubmitEvent) {
		e.preventDefault();
		if (newPassphraseProblem) return;
		const [old, chosen] = [current, passphrase];
		if (!(await action.run(() => vault.changePassphrase(old, chosen)))) return;
		go('home');
		ui.notify(t('profile.vault.change_done', 'Your vault passphrase is changed.'), 'success');
	}

	async function startNewPhrase(e: SubmitEvent) {
		e.preventDefault();
		const given = current;
		await action.run(async () => showPhrase(await vault.beginNewRecoveryPhrase(given), false));
	}

	async function lockNow() {
		await vault.lock().catch(() => {});
		go('home');
	}
</script>

<svelte:head>
	<title>{t('profile.section_vault', 'Vault key')} · OxiNimbus</title>
</svelte:head>

{#snippet newPassphraseFields()}
	<label>
		<span>{t('profile.vault.new_passphrase', 'New vault passphrase')}</span>
		<input
			type="password"
			autocomplete="off"
			data-testid="vault-new-passphrase"
			bind:value={passphrase}
			disabled={action.busy}
			oninput={action.clearError}
		/>
		<small class="section-cell__sub">
			{t(
				'profile.vault.passphrase_hint',
				{ min: MIN_LENGTH },
				'At least {{min}} characters. Several unrelated words work well. Do not reuse the password you sign in with.'
			)}
		</small>
	</label>
	<label>
		<span>{t('profile.vault.repeat_passphrase', 'The same passphrase again')}</span>
		<input
			type="password"
			autocomplete="off"
			data-testid="vault-repeat-passphrase"
			bind:value={repeat}
			disabled={action.busy}
			oninput={action.clearError}
		/>
	</label>
	{#if passphrase && repeat && newPassphraseProblem}
		<p class="section-cell__sub" data-testid="vault-passphrase-problem">{newPassphraseProblem}</p>
	{/if}
{/snippet}

{#snippet currentPassphraseField(label: string)}
	<label>
		<span>{label}</span>
		<input
			type="password"
			autocomplete="off"
			data-testid="vault-current-passphrase"
			bind:value={current}
			disabled={action.busy}
			oninput={action.clearError}
		/>
	</label>
{/snippet}

{#snippet failure()}
	{#if action.error}
		<p class="section-result section-result--error" role="alert" data-testid="vault-error">
			{action.error}
		</p>
	{/if}
{/snippet}

{#snippet working()}
	{#if action.busy}
		<p class="section-cell__sub" role="status" data-testid="vault-working">
			{t('profile.vault.working', 'Working. This takes a few seconds.')}
		</p>
	{/if}
{/snippet}

<ContentSection title={t('profile.section_vault', 'Vault key')}>
	{#if loadError}
		<div class="section-card vault__card vault__no-print">
			<p class="section-result section-result--error" role="alert" data-testid="vault-load-error">
				{loadError}
			</p>
			<div class="section-card__actions">
				<Button small data-testid="vault-retry" onclick={load}>
					{t('common.retry', 'Try Again')}
				</Button>
			</div>
		</div>
	{:else if vault.state === 'off' || (vault.state === 'unknown' && !serverConfig.features.vaults)}
		<div class="section-card vault__card" data-testid="vault-off">
			<h2>{t('profile.vault.off_title', 'Vaults are switched off')}</h2>
			<p>
				{t(
					'profile.vault.off_body',
					'Vaults are switched off on this server. Whoever runs the server can turn them on.'
				)}
			</p>
		</div>
	{:else if step === 'sheet'}
		<div class="section-card vault__card vault__sheet" data-testid="vault-sheet">
			<h2>{t('profile.vault.sheet_title', 'OxiNimbus vault recovery phrase')}</h2>
			<p class="vault__sheet-who">
				{session.user?.username ?? ''} · {formatDate(new Date().toISOString())}
			</p>
			<p>
				{t(
					'profile.vault.sheet_body',
					'These 24 words open your vault key if you forget your passphrase. Print this page or write the words down in order, and keep the paper somewhere safe. Do not store them in a file, a photo or an email.'
				)}
			</p>
			<ol class="vault__words" data-testid="vault-words">
				{#each words as word, i (i)}
					<li><span class="vault__word">{word}</span></li>
				{/each}
			</ol>
			<p class="vault__warning">
				{t(
					'profile.vault.sheet_warning',
					'Anyone who has these words can open your vault key. If you lose both the words and your passphrase, nobody can open your vaults again, not even an administrator.'
				)}
			</p>
			<div class="section-card__actions vault__no-print">
				<Button data-testid="vault-print" onclick={() => window.print()}>
					{t('profile.vault.print', 'Print')}
				</Button>
				<Button variant="primary" data-testid="vault-sheet-next" onclick={startCheck}>
					{t('profile.vault.sheet_next', 'I have written them down')}
				</Button>
				<Button data-testid="vault-sheet-cancel" onclick={() => void dropPhrase()}>
					{t('common.cancel', 'Cancel')}
				</Button>
			</div>
		</div>
	{:else if step === 'check'}
		<form class="section-card vault__card" data-testid="vault-check" onsubmit={finishPhrase}>
			<h2>{t('profile.vault.check_title', 'Check your recovery phrase')}</h2>
			<p>
				{t(
					'profile.vault.check_body',
					'Type these words from your paper, to be sure it is right. Nothing is stored until you do.'
				)}
			</p>
			{#each positions as position, i (position)}
				<label>
					<span>
						{t('profile.vault.check_word', { number: position + 1 }, 'Word {{number}}')}
					</span>
					<input
						type="text"
						autocomplete="off"
						autocapitalize="none"
						spellcheck="false"
						data-testid="vault-check-word-{i}"
						bind:value={typed[i]}
						disabled={action.busy}
					/>
				</label>
			{/each}
			{@render failure()}
			<div class="section-card__actions">
				<Button
					variant="primary"
					type="submit"
					disabled={!checkPasses || action.busy}
					data-testid="vault-check-finish"
				>
					{phraseIsFirst
						? t('profile.vault.check_finish', 'Finish setting up')
						: t('profile.vault.check_finish_new', 'Use the new phrase')}
				</Button>
				<Button
					disabled={action.busy}
					data-testid="vault-check-back"
					onclick={() => (step = 'sheet')}
				>
					{t('profile.vault.check_back', 'Show the words again')}
				</Button>
			</div>
		</form>
	{:else if vault.state === 'none'}
		<form class="section-card vault__card" data-testid="vault-setup" onsubmit={startSetup}>
			<h2>{t('profile.vault.setup_title', 'Set up your vault key')}</h2>
			<p>
				{t(
					'profile.vault.setup_body',
					'A vault is a drive whose files are encrypted in your browser before they are sent. The server, and the people who run it, cannot read them. Your vault key is what locks and opens your vaults.'
				)}
			</p>
			<p>
				{t(
					'profile.vault.setup_two',
					'You choose a passphrase for it, and you get a recovery phrase of 24 words to keep on paper. An administrator can reset the password you sign in with, but not these two. If you lose both, your vaults stay locked for good.'
				)}
			</p>
			{@render newPassphraseFields()}
			{@render failure()}
			{@render working()}
			<div class="section-card__actions">
				<Button
					variant="primary"
					type="submit"
					disabled={action.busy || newPassphraseProblem !== null}
					data-testid="vault-setup-next"
				>
					{t('profile.vault.setup_next', 'Continue')}
				</Button>
			</div>
		</form>
	{:else if step === 'recover'}
		<form class="section-card vault__card" data-testid="vault-recover" onsubmit={recover}>
			<h2>{t('profile.vault.recover_title', 'Open with your recovery phrase')}</h2>
			<p>
				{t(
					'profile.vault.recover_body',
					'Type the 24 words from your paper in order, with a space between them, and choose a new passphrase.'
				)}
			</p>
			<label>
				<span>{t('profile.vault.recovery_phrase', 'Recovery phrase')}</span>
				<textarea
					rows="4"
					autocomplete="off"
					autocapitalize="none"
					spellcheck="false"
					data-testid="vault-recovery-input"
					bind:value={recoveryInput}
					disabled={action.busy}
					oninput={action.clearError}></textarea>
			</label>
			{@render newPassphraseFields()}
			{@render failure()}
			{@render working()}
			<div class="section-card__actions">
				<Button
					variant="primary"
					type="submit"
					disabled={action.busy || !recoveryInput.trim() || newPassphraseProblem !== null}
					data-testid="vault-recover-submit"
				>
					{t('profile.vault.recover_submit', 'Open and set passphrase')}
				</Button>
				<Button
					disabled={action.busy}
					data-testid="vault-recover-cancel"
					onclick={() => go('home')}
				>
					{t('common.cancel', 'Cancel')}
				</Button>
			</div>
		</form>
	{:else if step === 'change'}
		<form class="section-card vault__card" data-testid="vault-change" onsubmit={changePassphrase}>
			<h2>{t('profile.vault.change_title', 'Change your vault passphrase')}</h2>
			{@render currentPassphraseField(
				t('profile.vault.current_passphrase', 'Current vault passphrase')
			)}
			{@render newPassphraseFields()}
			{@render failure()}
			{@render working()}
			<div class="section-card__actions">
				<Button
					variant="primary"
					type="submit"
					disabled={action.busy || !current || newPassphraseProblem !== null}
					data-testid="vault-change-submit"
				>
					{t('profile.vault.change_submit', 'Change passphrase')}
				</Button>
				<Button disabled={action.busy} data-testid="vault-change-cancel" onclick={() => go('home')}>
					{t('common.cancel', 'Cancel')}
				</Button>
			</div>
		</form>
	{:else if step === 'new-phrase'}
		<form class="section-card vault__card" data-testid="vault-new-phrase" onsubmit={startNewPhrase}>
			<h2>{t('profile.vault.new_phrase_title', 'Get a new recovery phrase')}</h2>
			<p>
				{t(
					'profile.vault.new_phrase_body',
					'Do this if your paper is lost or somebody may have seen it. You get 24 new words. The old ones stop working once you have typed some of the new ones back.'
				)}
			</p>
			{@render currentPassphraseField(t('profile.vault.passphrase', 'Vault passphrase'))}
			{@render failure()}
			{@render working()}
			<div class="section-card__actions">
				<Button
					variant="primary"
					type="submit"
					disabled={action.busy || !current}
					data-testid="vault-new-phrase-submit"
				>
					{t('profile.vault.setup_next', 'Continue')}
				</Button>
				<Button
					disabled={action.busy}
					data-testid="vault-new-phrase-cancel"
					onclick={() => go('home')}
				>
					{t('common.cancel', 'Cancel')}
				</Button>
			</div>
		</form>
	{:else if vault.state === 'locked'}
		<form class="section-card vault__card" data-testid="vault-locked" onsubmit={unlock}>
			<h2>{t('profile.vault.locked_title', 'Your vault key is locked')}</h2>
			<p>
				{t(
					'profile.vault.locked_body',
					'Type your vault passphrase to open it in this tab. It locks again when you sign out, close or reload the tab, or leave it unused for 15 minutes.'
				)}
			</p>
			{@render currentPassphraseField(t('profile.vault.passphrase', 'Vault passphrase'))}
			{@render failure()}
			{@render working()}
			<div class="section-card__actions">
				<Button
					variant="primary"
					type="submit"
					disabled={action.busy || !current}
					data-testid="vault-unlock"
				>
					{t('profile.vault.unlock', 'Unlock')}
				</Button>
				<Button disabled={action.busy} data-testid="vault-forgot" onclick={() => go('recover')}>
					{t('profile.vault.forgot', 'I forgot my passphrase')}
				</Button>
			</div>
		</form>
	{:else if vault.state === 'unlocked'}
		<div class="section-card vault__card" data-testid="vault-unlocked">
			<h2>{t('profile.vault.unlocked_title', 'Your vault key is open in this tab')}</h2>
			{#if vault.keys}
				<p class="section-cell__sub" data-testid="vault-dates">
					{t(
						'profile.vault.dates',
						{
							created: formatDate(vault.keys.created_at),
							updated: formatDate(vault.keys.updated_at)
						},
						'Set up on {{created}}. Passphrase or recovery phrase last changed on {{updated}}.'
					)}
				</p>
			{/if}
			<div class="section-card__actions">
				<Button data-testid="vault-lock" onclick={() => void lockNow()}>
					{t('profile.vault.lock', 'Lock now')}
				</Button>
				<Button data-testid="vault-change-open" onclick={() => go('change')}>
					{t('profile.vault.change_submit', 'Change passphrase')}
				</Button>
				<Button data-testid="vault-new-phrase-open" onclick={() => go('new-phrase')}>
					{t('profile.vault.new_phrase_open', 'New recovery phrase')}
				</Button>
			</div>
		</div>
	{/if}
</ContentSection>

<style>
	.vault__card {
		display: flex;
		flex-direction: column;
		gap: var(--space-3);
		min-width: 0;
		max-width: 48rem;
		color: var(--color-text);
		container-type: inline-size;
	}

	.vault__card > h2 {
		margin: 0;
	}

	.vault__card label {
		display: flex;
		flex-direction: column;
		gap: var(--space-1);
		max-width: 28rem;
	}

	.vault__card input,
	.vault__card textarea {
		padding: var(--space-2) var(--space-3);
		border: 1px solid var(--color-border);
		border-radius: var(--radius-md);
		background: var(--color-bg-input);
		color: var(--color-text);
		font: inherit;
	}

	.vault__words {
		display: grid;
		grid-template-columns: repeat(2, minmax(0, 1fr));
		gap: var(--space-2) var(--space-5);
		margin: 0;
		padding-inline-start: var(--space-6);
	}

	.vault__word {
		font-family: var(--font-mono, monospace);
		font-weight: var(--weight-semibold);
	}

	.vault__warning {
		font-weight: var(--weight-semibold);
	}

	.vault__sheet-who {
		margin: 0;
	}

	@container (min-width: 40rem) {
		.vault__words {
			grid-template-columns: repeat(4, minmax(0, 1fr));
		}
	}

	@media print {
		.vault__no-print {
			display: none;
		}

		.vault__words {
			grid-template-columns: repeat(3, minmax(0, 1fr));
		}
	}
</style>
