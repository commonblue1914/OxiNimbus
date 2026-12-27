<script lang="ts" module>
	/** What the card tells the page that mounts it. */
	export interface PartnerSharesReport {
		/**
		 * The number of shares the card shows. Zero while the list loads,
		 * when nothing was received and when the list could not be read: all
		 * the times the card has no rows, whatever else it draws.
		 */
		rows: number;
		/**
		 * The list could not be read. The card then shows its one line and
		 * knows nothing about what was shared: zero rows is not "nothing was
		 * shared", and the page must not say so.
		 */
		failed: boolean;
	}
</script>

<script lang="ts">
	/**
	 * "Shared by partner organizations", above the list on `/shared-with-me`:
	 * what people at partner organizations shared with this person.
	 *
	 * These are not rows of the list below it. That list holds items on
	 * this server; these stay on the partner's server and are only reached
	 * through this one, so they get their own card and their own page
	 * (`/partner-shares/{id}`) instead of pretending to be ordinary files.
	 *
	 * The card draws nothing until there is something to show: while the
	 * list loads, and when nothing was received, the page looks exactly as
	 * it does without the feature. A list that could not be read is one
	 * muted line, because the page's own list is still good.
	 *
	 * Nothing is accepted, declined or removed without a click, and a
	 * refusal is shown on the share it is about, which stays as it was.
	 * Names of items, people and organizations come from the partner: they
	 * are only ever rendered as text.
	 *
	 * The page that mounts this decides who gets it
	 * (`partnerSharingAvailable()`); mounted, it asks the server. It tells
	 * that page two things the page's own list cannot know (`onreport`): how
	 * many shares it shows, and whether its list could not be read. With
	 * shares up here, "Nothing has been shared with you yet" under them
	 * would be false, and this card's heading needs the page's title before
	 * it; with the list unread, the same sentence would be a guess.
	 */
	import { onMount, tick, untrack } from 'svelte';
	import { SvelteMap, SvelteSet } from 'svelte/reactivity';
	import { resolve } from '$app/paths';
	// `/shared-with-me` is not a `ContentSection`, so nothing else on it loads
	// the section styles this card and its table are drawn with.
	import '$lib/styles/ported/section.css';
	import {
		acceptPartnerShare,
		listPartnerShares,
		removePartnerShare,
		type PartnerShareDto
	} from '$lib/api/endpoints/partners';
	import Button from '$lib/components/Button.svelte';
	import ConfirmButton from '$lib/components/ConfirmButton.svelte';
	import DataTable from '$lib/components/DataTable.svelte';
	import Icon from '$lib/icons/Icon.svelte';
	import { t } from '$lib/i18n/index.svelte';
	import { confirmDialog } from '$lib/stores/dialogs.svelte';
	import { formatDate } from '$lib/utils/display';
	import { partnerErrorMessage } from '$lib/utils/partnerErrors';
	import {
		PARTNER_SHARE_ROUTE,
		accessLabel,
		partnerShareParams,
		sharedByLabel
	} from './browser/partnerShares';

	interface Props {
		/** Called with what the card shows, at first and each time it changes. */
		onreport?: (report: PartnerSharesReport) => void;
	}
	let { onreport }: Props = $props();

	/** `null` until the list has been read. */
	let shares = $state<PartnerShareDto[] | null>(null);
	let loadFailed = $state(false);

	// One place for every way the report changes (the load, a failed load, a
	// decline, a removal), so a new one cannot forget to say so. `untrack`:
	// only the two facts re-run this, not what the page's callback happens to
	// read.
	const shown = $derived(shares?.length ?? 0);
	$effect(() => {
		const report: PartnerSharesReport = { rows: shown, failed: loadFailed };
		untrack(() => onreport?.(report));
	});
	/** Shares with a call under way: their buttons wait for it. */
	const busy = new SvelteSet<string>();
	/** The last refusal for a share, shown in its row. */
	const refusals = new SvelteMap<string, string>();

	onMount(async () => {
		try {
			shares = await listPartnerShares();
		} catch {
			loadFailed = true;
		}
	});

	/** What stands in the way of opening a share, if anything. */
	type Trouble = 'paused' | 'withdrawn' | 'no-answer' | null;

	function troubleOf(share: PartnerShareDto): Trouble {
		if (!share.usable) return 'paused';
		if (share.last_error === 'withdrawn') return 'withdrawn';
		if (share.last_error === 'unreachable' || share.last_error === 'unreadable') {
			return 'no-answer';
		}
		return null;
	}

	/**
	 * Open stays unless this organization's own administrator has the
	 * partner switched off. What the partner did last time is no reason to
	 * take it away: a server that did not answer may answer now, and one
	 * that refused may only have had us paused. A refusal reads the same
	 * for a share that was taken back and for a pause on their side, the
	 * server records it as `withdrawn` either way, and only the next read
	 * that works clears it. Without Open that read never happens, and a
	 * share that works again says it is gone for good.
	 */
	function canOpen(share: PartnerShareDto): boolean {
		return share.state === 'accepted' && troubleOf(share) !== 'paused';
	}

	/** The card, to find a row's buttons in. */
	let card = $state<HTMLElement | null>(null);

	/**
	 * Put the keyboard on the first control of a share's row. Accepting
	 * swaps Accept and Decline for Open and Remove, so the button that was
	 * pressed is gone: without this the keyboard is left on nothing, and
	 * the next Tab starts from the top of the page instead of at "Open".
	 */
	async function focusRowActions(id: string) {
		await tick();
		const cells = card?.querySelectorAll<HTMLElement>('.partner-shares__actions') ?? [];
		for (const cell of cells) {
			if (cell.dataset.share !== id) continue;
			cell.querySelector<HTMLElement>('a, button')?.focus();
			return;
		}
	}

	async function accept(share: PartnerShareDto) {
		busy.add(share.id);
		refusals.delete(share.id);
		let done = false;
		try {
			const accepted = await acceptPartnerShare(share.id);
			shares = (shares ?? []).map((s) => (s.id === share.id ? accepted : s));
			done = true;
		} catch (e) {
			refusals.set(share.id, partnerErrorMessage(e));
		} finally {
			busy.delete(share.id);
		}
		// After the row's buttons are usable again, not before.
		if (done) await focusRowActions(share.id);
	}

	/** Declining and removing are one call: the share leaves this person's list. */
	async function drop(share: PartnerShareDto) {
		await removePartnerShare(share.id);
		refusals.delete(share.id);
		shares = (shares ?? []).filter((s) => s.id !== share.id);
	}

	async function remove(share: PartnerShareDto) {
		busy.add(share.id);
		refusals.delete(share.id);
		try {
			await drop(share);
		} catch (e) {
			refusals.set(share.id, partnerErrorMessage(e));
		} finally {
			busy.delete(share.id);
		}
	}

	function decline(share: PartnerShareDto) {
		void confirmDialog({
			title: t('partner_shares.decline_title', 'Decline this share?'),
			message: t(
				'partner_shares.decline_message',
				{ name: share.name, sender: share.sender_name },
				'"{{name}}" is taken off your list. {{sender}} is not told. To get it later, they would have to share it with you again.'
			),
			confirmText: t('partner_shares.decline', 'Decline'),
			danger: true,
			// A refusal stays in the dialog that asked. Rethrown as a plain
			// error so the dialog shows the server's sentence as written.
			action: async () => {
				try {
					await drop(share);
				} catch (e) {
					throw new Error(partnerErrorMessage(e), { cause: e });
				}
			}
		});
	}
</script>

{#if loadFailed}
	<div class="section-page partner-shares" data-testid="partner-shares-panel">
		<p class="muted partner-shares__failed" data-testid="partner-shares-load-failed">
			{t(
				'partner_shares.load_failed',
				'What partner organizations shared with you could not be loaded right now.'
			)}
		</p>
	</div>
{:else if shares && shares.length > 0}
	<div class="section-page partner-shares" bind:this={card} data-testid="partner-shares-panel">
		<section class="section-card" aria-labelledby="partner-shares-title">
			<h2 id="partner-shares-title">
				{t('partner_shares.title', 'Shared by partner organizations')}
			</h2>
			<p class="muted partner-shares__lead">
				{t(
					'partner_shares.lead',
					'People at partner organizations shared these with you. The files stay at the partner organization: you open them from here.'
				)}
			</p>

			{#snippet itemCell(s: PartnerShareDto)}
				{@const trouble = troubleOf(s)}
				{@const refusal = refusals.get(s.id)}
				<div class="partner-shares__item">
					<span class="partner-shares__icon">
						<Icon
							name={s.is_folder ? 'folder' : 'file'}
							title={s.is_folder
								? t('partner_shares.kind_folder', 'Folder')
								: t('partner_shares.kind_file', 'File')}
						/>
					</span>
					<div class="partner-shares__stack">
						<span class="partner-shares__name" class:partner-shares__name--paused={!s.usable}>
							{s.name}
						</span>
						{#if trouble === 'paused'}
							<span class="partner-shares__status" data-testid={`partner-share-paused-${s.id}`}>
								<Icon name="pause" />
								{t(
									'partner_shares.paused',
									{ partner: s.partner_name },
									'Paused: {{partner}} is not an approved partner right now.'
								)}
							</span>
						{:else if trouble === 'withdrawn'}
							<span class="partner-shares__status" data-testid={`partner-share-withdrawn-${s.id}`}>
								{t(
									'partner_shares.withdrawn',
									{ partner: s.partner_name },
									'{{partner}} refused access the last time this was opened. It may have been withdrawn.'
								)}
							</span>
						{:else if trouble === 'no-answer'}
							<span class="partner-shares__status" data-testid={`partner-share-no-answer-${s.id}`}>
								{t(
									'partner_shares.no_answer',
									{ partner: s.partner_name },
									"{{partner}}'s server did not answer the last time this was opened. Try again later."
								)}
							</span>
						{:else if s.state === 'pending'}
							<span class="muted">
								{t('partner_shares.pending', 'Waiting for you to accept.')}
							</span>
						{/if}
						{#if refusal}
							<span
								class="section-result section-result--error"
								role="alert"
								data-testid={`partner-share-error-${s.id}`}
							>
								{refusal}
							</span>
						{/if}
					</div>
				</div>
			{/snippet}

			{#snippet fromCell(s: PartnerShareDto)}
				<span class="partner-shares__fact" class:partner-shares__fact--paused={!s.usable}>
					{sharedByLabel(s)}
				</span>
			{/snippet}

			{#snippet whenCell(s: PartnerShareDto)}
				<span class="muted partner-shares__short">{formatDate(s.created_at)}</span>
			{/snippet}

			{#snippet accessCell(s: PartnerShareDto)}
				<span
					class="partner-shares__fact partner-shares__short"
					class:partner-shares__fact--paused={!s.usable}
				>
					{accessLabel(s.can_write)}
				</span>
			{/snippet}

			{#snippet actionsCell(s: PartnerShareDto)}
				<div class="partner-shares__actions" data-share={s.id}>
					{#if s.state === 'pending'}
						<Button
							variant="primary"
							small
							disabled={busy.has(s.id)}
							data-testid={`partner-share-accept-${s.id}`}
							onclick={() => void accept(s)}
						>
							{t('partner_shares.accept', 'Accept')}
						</Button>
						<Button
							small
							disabled={busy.has(s.id)}
							data-testid={`partner-share-decline-${s.id}`}
							onclick={() => decline(s)}
						>
							{t('partner_shares.decline', 'Decline')}
						</Button>
					{:else}
						{#if canOpen(s)}
							<a
								class="btn btn-secondary btn-sm"
								href={resolve(PARTNER_SHARE_ROUTE, partnerShareParams(s.id))}
								data-testid={`partner-share-open-${s.id}`}
							>
								{t('partner_shares.open', 'Open')}
							</a>
						{/if}
						<ConfirmButton
							class="btn btn-secondary btn-sm"
							title={t(
								'partner_shares.remove_title',
								{ partner: s.partner_name },
								'Remove from your list. The item stays at {{partner}}.'
							)}
							confirmLabel={t('partner_shares.remove_confirm', 'Remove from my list?')}
							disabled={busy.has(s.id)}
							data-testid={`partner-share-remove-${s.id}`}
							onconfirm={() => void remove(s)}>{t('common.remove', 'Remove')}</ConfirmButton
						>
					{/if}
				</div>
			{/snippet}

			<DataTable
				variant="partner-shares"
				rows={shares}
				rowKey={(s) => s.id}
				rowTestId={(s) => `partner-share-${s.id}`}
				testId="partner-shares-table"
				columns={[
					{
						area: 'item',
						label: t('files.name', 'Name'),
						cell: itemCell,
						unlabelled: true
					},
					{ area: 'from', label: t('share.col_shared_by', 'Shared by'), cell: fromCell },
					{ area: 'when', label: t('share.col_shared', 'Shared'), cell: whenCell },
					{
						area: 'access',
						label: t('partner_shares.col_access', 'Access'),
						cell: accessCell,
						unlabelled: true
					},
					{
						area: 'actions',
						label: t('partner_shares.col_actions', 'Actions'),
						cell: actionsCell,
						unlabelled: true
					}
				]}
			/>
		</section>
	</div>
{/if}

<style>
	/* The gap to the list below, as the page's other notice above it has. */
	.partner-shares {
		margin-bottom: var(--space-4);
	}

	.partner-shares__failed,
	.partner-shares__lead {
		margin: 0;
	}

	.partner-shares__lead {
		margin-bottom: var(--space-3);
	}

	.partner-shares__item {
		display: flex;
		align-items: flex-start;
		gap: var(--space-2);
		min-width: 0;
	}

	.partner-shares__icon {
		flex-shrink: 0;
		color: var(--color-text-muted);
	}

	.partner-shares__stack {
		display: flex;
		flex-direction: column;
		min-width: 0;
		/* A name from elsewhere can be one long word: break it when the cell
		   is narrower than it, instead of widening the card. */
		overflow-wrap: break-word;
	}

	.partner-shares__name {
		font-weight: var(--weight-semibold);
	}

	.partner-shares__name--paused {
		font-weight: var(--weight-normal);
		color: var(--color-text-muted);
	}

	.partner-shares__fact--paused {
		color: var(--color-text-muted);
	}

	/* A date or a permission: a few words that belong on one line. The name
	   and who shared it have the text that can wrap. */
	.partner-shares__short {
		white-space: nowrap;
	}

	.partner-shares__status {
		color: var(--color-warning-text);
		font-size: var(--text-sm);
	}

	.partner-shares__actions {
		display: flex;
		flex-wrap: wrap;
		/* A link and a button measure their label differently: same height. */
		align-items: stretch;
		justify-content: flex-end;
		gap: var(--space-2);
	}

	/* As long as the list is a table (`section.css` makes it cards below
	   this), the two buttons stay side by side: wrapped, "Remove" went under
	   "Open" in every row whose name was long. */
	@media (width > 48rem) {
		.partner-shares__actions {
			flex-wrap: nowrap;
		}
	}
</style>
