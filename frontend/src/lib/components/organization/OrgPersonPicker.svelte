<script lang="ts">
	/**
	 * Pick one person from the people the caller administers.
	 *
	 * **Why this exists beside the share dialog's recipient search.** That
	 * search covers the whole directory. Appointing a unit administrator
	 * and naming who looks after a switched-off account's files both need
	 * "someone within my units", and the server refuses anyone else — so a
	 * directory-wide picker would mostly offer people who cannot be chosen.
	 * This one asks `/api/org-units/users`, which already answers within
	 * the caller's reach.
	 */
	import { listOrgUsers, type OrgUnitUserDto } from '$lib/api/endpoints/orgUnits';
	import Icon from '$lib/icons/Icon.svelte';
	import { t } from '$lib/i18n/index.svelte';
	import { errorMessage } from '$lib/utils/errors';
	import { latestRequest } from '$lib/utils/latestRequest';
	import { personLabel } from './orgFormat';

	interface Props {
		value: OrgUnitUserDto | null;
		/** Ids never offered: the person being acted on, the caller. */
		exclude?: string[];
		/** An extra rule a candidate must pass. */
		accept?: (u: OrgUnitUserDto) => boolean;
		placeholder?: string;
		disabled?: boolean;
		testId?: string;
		/** The pick changed (also to nothing). */
		onchange?: () => void;
	}

	let {
		value = $bindable(null),
		exclude = [],
		accept,
		placeholder,
		disabled = false,
		testId = 'org-person-picker',
		onchange
	}: Props = $props();

	let query = $state('');
	let results = $state<OrgUnitUserDto[]>([]);
	let searching = $state(false);
	let searched = $state(false);
	let failure = $state<string | null>(null);
	let timer: ReturnType<typeof setTimeout> | null = null;
	// A slow answer for "an" must not overwrite the answer for "ana".
	const searches = latestRequest();

	function onInput() {
		if (timer) clearTimeout(timer);
		failure = null;
		const q = query.trim();
		if (!q) {
			searches.cancel();
			searching = false;
			results = [];
			searched = false;
			return;
		}
		timer = setTimeout(() => void search(q), 200);
	}

	async function search(q: string) {
		const ctl = searches.next();
		searching = true;
		try {
			const page = await listOrgUsers({ q, limit: 8 });
			if (!searches.isCurrent(ctl)) return;
			results = page.users.filter(
				(u) => u.active && !u.is_external && !exclude.includes(u.id) && (accept?.(u) ?? true)
			);
			searched = true;
		} catch (e) {
			if (!searches.isCurrent(ctl)) return;
			failure = errorMessage(e);
			results = [];
		} finally {
			if (searches.isCurrent(ctl)) searching = false;
		}
	}

	function pick(u: OrgUnitUserDto) {
		value = u;
		query = '';
		results = [];
		searched = false;
		onchange?.();
	}

	function clear() {
		value = null;
		onchange?.();
	}
</script>

<div class="picker" data-testid={testId}>
	{#if value}
		<div class="picker__chosen">
			<span class="picker__avatar"><Icon name="user" /></span>
			<span class="picker__text">
				<span class="picker__name">{personLabel(value)}</span>
				<span class="picker__sub">{value.email}</span>
			</span>
			<button
				type="button"
				class="picker__change"
				{disabled}
				data-testid={`${testId}-clear`}
				onclick={clear}>{t('organization.picker_change', 'Change')}</button
			>
		</div>
	{:else}
		<input
			type="text"
			class="picker__input"
			placeholder={placeholder ?? t('organization.picker_placeholder', 'Search by name or email…')}
			bind:value={query}
			{disabled}
			autocomplete="off"
			data-testid={`${testId}-input`}
			oninput={onInput}
		/>
		{#if failure}
			<p class="form-error" role="alert">{failure}</p>
		{:else if searching}
			<p class="picker__note">{t('common.loading', 'Loading…')}</p>
		{:else if results.length > 0}
			<ul class="picker__results">
				{#each results as u (u.id)}
					<li>
						<button
							type="button"
							class="picker__opt"
							data-testid={`${testId}-opt-${u.id}`}
							onclick={() => pick(u)}
						>
							<span class="picker__avatar"><Icon name="user" /></span>
							<span class="picker__text">
								<span class="picker__name">{personLabel(u)}</span>
								<span class="picker__sub">{u.email}</span>
							</span>
						</button>
					</li>
				{/each}
			</ul>
		{:else if searched}
			<p class="picker__note">
				{t('organization.picker_none', 'Nobody in your units matches.')}
			</p>
		{/if}
	{/if}
</div>

<style>
	.picker {
		display: flex;
		flex-direction: column;
		gap: var(--space-1);
	}

	.picker__input {
		width: 100%;
		padding: var(--space-2) var(--space-3);
		border: 1px solid var(--color-border);
		border-radius: var(--radius-md);
		background: var(--color-bg-input);
		color: var(--color-text);
	}

	.picker__results {
		list-style: none;
		margin: 0;
		padding: 0;
		border: 1px solid var(--color-border);
		border-radius: var(--radius-md);
		background: var(--color-bg-surface);
		max-height: 14rem;
		overflow: auto;
	}

	.picker__opt,
	.picker__chosen {
		display: flex;
		align-items: center;
		gap: var(--space-2);
		width: 100%;
		padding: var(--space-2) var(--space-3);
		text-align: left;
	}

	.picker__opt {
		border: none;
		background: none;
		color: var(--color-text);
		cursor: pointer;
	}

	.picker__opt:hover,
	.picker__opt:focus-visible {
		background: var(--color-bg-hover);
	}

	.picker__chosen {
		border: 1px solid var(--color-border);
		border-radius: var(--radius-md);
		background: var(--color-bg-subtle);
	}

	.picker__avatar {
		display: grid;
		place-items: center;
		width: 1.75rem;
		height: 1.75rem;
		border-radius: 50%;
		background: var(--color-accent-bg, var(--color-bg-muted));
		color: var(--color-accent-text, var(--color-text));
		font-size: var(--text-xs);
		flex-shrink: 0;
	}

	.picker__text {
		display: flex;
		flex-direction: column;
		flex: 1;
		min-width: 0;
	}

	.picker__name,
	.picker__sub {
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}

	.picker__sub,
	.picker__note {
		color: var(--color-text-muted);
		font-size: var(--text-sm);
	}

	.picker__note {
		margin: 0;
	}

	.picker__change {
		border: none;
		background: none;
		color: var(--color-accent);
		cursor: pointer;
		font-size: var(--text-sm);
		flex-shrink: 0;
	}
</style>
