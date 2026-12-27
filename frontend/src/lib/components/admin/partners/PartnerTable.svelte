<script lang="ts">
	/**
	 * The approved partner organizations, and what an administrator does to
	 * one: check it now, suspend or resume it, edit its name and end date,
	 * remove it.
	 *
	 * Split from the card because the list carries three dialogs of its own.
	 * It never fetches: the card owns the list, and every change here hands
	 * the server's answer for that one partner back up (`onchanged`,
	 * `onremoved`), so a row only ever shows what the server holds.
	 *
	 * **What needs a second click.** Suspending stops sharing in both
	 * directions and removing withdraws every share for good, so each opens
	 * a dialog that says what will happen first; removing also shows what is
	 * at stake in numbers. Checking and resuming change nothing anyone could
	 * regret and run on the one click. A dialog's refusal is shown in that
	 * dialog; a refused check or resume is shown above the list
	 * (`docs/architecture/ui-conventions.md`), on a line of that partner's
	 * own, since several can be out at once.
	 *
	 * **A partner that is gone.** The list is as old as the page. When the
	 * server no longer has a partner (another administrator removed it), every
	 * action on its row is answered 404: the row goes too, and a line says so
	 * (`orGone`).
	 *
	 * **Everything about a partner is someone else's text.** Its name, its
	 * address and what its server calls itself come from another
	 * organization and are only ever rendered as text. The status chip's
	 * class comes from a fixed map, never from a value the server sent.
	 */
	import type { Snippet } from 'svelte';
	import { SvelteMap, SvelteSet } from 'svelte/reactivity';
	import { ApiError } from '$lib/api/client';
	import {
		checkPartner,
		removePartner,
		suspendPartner,
		updatePartner,
		type PartnerDto,
		type UpdatePartnerDto
	} from '$lib/api/endpoints/partners';
	import ActionMenu, { type ActionMenuItem } from '$lib/components/ActionMenu.svelte';
	import Button from '$lib/components/Button.svelte';
	import DataTable from '$lib/components/DataTable.svelte';
	import Modal from '$lib/components/Modal.svelte';
	import { useAsyncAction } from '$lib/composables/useAsyncAction.svelte';
	import Icon from '$lib/icons/Icon.svelte';
	import { t } from '$lib/i18n/index.svelte';
	import { formatDate } from '$lib/utils/display';
	import { partnerErrorMessage } from '$lib/utils/partnerErrors';
	import { coarseTimeAgo } from '$lib/utils/time';
	import PartnerDetailFields from './PartnerDetailFields.svelte';
	import {
		dayOf,
		endDayProblem,
		endOfDayIso,
		lastCheckProblem,
		partnerState,
		partnerStateLabel,
		type PartnerState
	} from './partnerFormat';

	interface Props {
		partners: PartnerDto[];
		/** The server's new answer for one partner. */
		onchanged: (partner: PartnerDto) => void;
		onremoved: (id: string) => void;
		/** In place of the table while there are no partners. The lines above
		 *  it stay: the last partner's says why the list is empty now. */
		empty?: Snippet;
	}

	let { partners, onchanged, onremoved, empty }: Props = $props();

	const CHIP: Record<PartnerState, string> = {
		active: 'active',
		suspended: 'warning',
		ended: 'inactive'
	};

	type Note = { kind: 'ok' | 'warn' | 'error'; text: string };
	/**
	 * The lines above the list: how the last one-click action went, one per
	 * partner, in the order the answers came. Keyed by partner and not one
	 * line for the whole list, because checks run side by side (`busy`
	 * below): with one line, the second answer replaced the first, and
	 * starting a check took away the result of another partner's. Whatever
	 * came back last was all that could be read, and a refusal nobody had
	 * seen yet was gone.
	 *
	 * Every line names its partner, since there can be several.
	 */
	const notes = new SvelteMap<string, Note>();

	/**
	 * Something new starts for a partner, or it has just been changed: what
	 * its line said is over. Other partners' lines stay. The one exception
	 * is a line about a partner that has been removed since ("…is no longer
	 * a partner organization"): nothing can start for it any more, so it
	 * goes with the next thing done on the list.
	 */
	function clearNote(id: string) {
		notes.delete(id);
		for (const noted of [...notes.keys()]) {
			if (!partners.some((p) => p.id === noted)) notes.delete(noted);
		}
	}

	/** A check or a resume that was refused, said with the partner's name. */
	function refused(p: PartnerDto, e: unknown): Note {
		return {
			kind: 'error',
			text: t(
				'admin.partners.action_refused',
				{ name: p.display_name, reason: partnerErrorMessage(e) },
				'{{name}}: {{reason}}'
			)
		};
	}

	/**
	 * Run one request about a partner. When the server no longer has that
	 * partner, take its row off the list and say so, and count the request as
	 * done: nothing is left to try again. Any other failure is the caller's.
	 */
	async function orGone(p: PartnerDto, request: () => Promise<void>): Promise<void> {
		try {
			await request();
		} catch (e) {
			if (!(e instanceof ApiError && e.status === 404)) throw e;
			notes.set(p.id, {
				kind: 'warn',
				text: t(
					'admin.partners.gone',
					{ name: p.display_name },
					'{{name}} is not on the list any more. Another administrator may have removed it.'
				)
			});
			onremoved(p.id);
		}
	}

	/**
	 * The partners a check or a resume is running for. A set, because the
	 * two run on one click each and an administrator starts the next before
	 * the first has answered: with one id, the second row's start took
	 * "Working…" off the first row, and its end gave that row its menu back
	 * while its own check was still out.
	 */
	const busy = new SvelteSet<string>();

	// ── Check now, resume (one click) ───────────────────────────────────

	async function check(p: PartnerDto) {
		busy.add(p.id);
		clearNote(p.id);
		try {
			await orGone(p, async () => {
				const now = await checkPartner(p.id);
				onchanged(now);
				const problem = lastCheckProblem(now.last_error);
				const note: Note = problem
					? {
							kind: 'warn',
							text: t(
								'admin.partners.check_problem',
								{ name: now.display_name, problem },
								'{{name}}: {{problem}}.'
							)
						}
					: {
							kind: 'ok',
							text: t(
								'admin.partners.check_ok',
								{ name: now.display_name },
								"{{name}}'s server answered the check."
							)
						};
				notes.set(p.id, note);
			});
		} catch (e) {
			notes.set(p.id, refused(p, e));
		} finally {
			busy.delete(p.id);
		}
	}

	async function resume(p: PartnerDto) {
		busy.add(p.id);
		clearNote(p.id);
		try {
			await orGone(p, async () => {
				const now = await suspendPartner(p.id, false);
				onchanged(now);
				// Resumed is not the same as working: the end date may have passed
				// while it was suspended.
				const note: Note = now.usable
					? {
							kind: 'ok',
							text: t(
								'admin.partners.resumed',
								{ name: now.display_name },
								'Sharing with {{name}} works again.'
							)
						}
					: {
							kind: 'warn',
							text: t(
								'admin.partners.resumed_ended',
								{ name: now.display_name },
								'{{name}} is no longer suspended, but its end date has passed. Change the end date to share with it again.'
							)
						};
				notes.set(p.id, note);
			});
		} catch (e) {
			notes.set(p.id, refused(p, e));
		} finally {
			busy.delete(p.id);
		}
	}

	// ── Suspend ─────────────────────────────────────────────────────────

	let suspendTarget = $state<PartnerDto | null>(null);
	const suspendAction = useAsyncAction(partnerErrorMessage);

	function openSuspend(p: PartnerDto) {
		suspendAction.clearError();
		suspendTarget = p;
	}

	async function submitSuspend() {
		const target = suspendTarget;
		if (!target) return;
		const ok = await suspendAction.run(() =>
			orGone(target, async () => {
				onchanged(await suspendPartner(target.id, true));
				clearNote(target.id);
			})
		);
		if (ok) suspendTarget = null;
	}

	// ── Edit ────────────────────────────────────────────────────────────

	let editTarget = $state<PartnerDto | null>(null);
	let editName = $state('');
	let editEndDay = $state('');
	const editAction = useAsyncAction(partnerErrorMessage);

	function openEdit(p: PartnerDto) {
		editName = p.display_name;
		editEndDay = dayOf(p.expires_at);
		editAction.clearError();
		editTarget = p;
	}

	async function submitEdit(e: Event) {
		e.preventDefault();
		const target = editTarget;
		const shown = editName.trim();
		if (!target || !shown || editAction.busy) return;
		const ok = await editAction.run(async () => {
			// The server replaces both fields, so both always go. An end date
			// the administrator did not touch goes back exactly as it came
			// (not rounded to the end of its day), and an emptied one is left
			// out, which removes it.
			const dto: UpdatePartnerDto = { display_name: shown };
			const untouched = editEndDay === dayOf(target.expires_at);
			// A changed date that cannot be read is refused here, not left
			// out: left out, the server would remove the end date.
			const unreadable = untouched ? null : endDayProblem(editEndDay);
			if (unreadable) throw new Error(unreadable);
			const ends = untouched ? (target.expires_at ?? null) : endOfDayIso(editEndDay);
			if (ends) dto.expires_at = ends;
			await orGone(target, async () => {
				onchanged(await updatePartner(target.id, dto));
				clearNote(target.id);
			});
		});
		if (ok) editTarget = null;
	}

	// ── Remove ──────────────────────────────────────────────────────────

	let removeTarget = $state<PartnerDto | null>(null);
	const removeAction = useAsyncAction(partnerErrorMessage);

	function openRemove(p: PartnerDto) {
		removeAction.clearError();
		removeTarget = p;
	}

	async function submitRemove() {
		const target = removeTarget;
		if (!target) return;
		const ok = await removeAction.run(() =>
			orGone(target, async () => {
				await removePartner(target.id);
				notes.set(target.id, {
					kind: 'ok',
					text: t(
						'admin.partners.removed',
						{ name: target.display_name },
						'{{name}} is no longer a partner organization.'
					)
				});
				onremoved(target.id);
			})
		);
		if (ok) removeTarget = null;
	}

	// ── Row menu ────────────────────────────────────────────────────────

	function actionsFor(p: PartnerDto): ActionMenuItem[] {
		const waiting = busy.has(p.id);
		return [
			{
				key: 'check',
				label: t('admin.partners.action_check', 'Check now'),
				icon: 'repeat',
				disabled: waiting,
				run: () => void check(p)
			},
			partnerState(p) === 'suspended'
				? {
						key: 'resume',
						label: t('admin.partners.action_resume', 'Resume'),
						icon: 'play',
						disabled: waiting,
						run: () => void resume(p)
					}
				: {
						key: 'suspend',
						label: t('admin.partners.action_suspend', 'Suspend'),
						icon: 'pause',
						disabled: waiting,
						run: () => openSuspend(p)
					},
			{
				key: 'edit',
				label: t('admin.partners.action_edit', 'Edit name and end date'),
				icon: 'pen',
				run: () => openEdit(p)
			},
			{
				key: 'remove',
				label: t('admin.partners.action_remove', 'Remove partner'),
				icon: 'trash',
				danger: true,
				run: () => openRemove(p)
			}
		];
	}
</script>

<!-- The three numbers that say how much a partner is in use: once in its
     row, once in the dialog that asks before all of it is withdrawn. -->
{#snippet counts(p: PartnerDto)}
	<span class="partner-counts">
		<span>{t('admin.partners.count_contacts', { n: p.contact_count }, 'Contacts: {{n}}')}</span>
		<span>{t('admin.partners.count_sent', { n: p.sent_count }, 'Shared with them: {{n}}')}</span>
		<span>
			{t('admin.partners.count_received', { n: p.received_count }, 'Received from them: {{n}}')}
		</span>
	</span>
{/snippet}

{#snippet whoCell(p: PartnerDto)}
	<div class="partner-who">
		<span class="partner-who__name">{p.display_name}</span>
		<span class="muted section-mono partner-who__host">{p.host}</span>
	</div>
{/snippet}

{#snippet statusCell(p: PartnerDto)}
	{@const state = partnerState(p)}
	{@const problem = lastCheckProblem(p.last_error)}
	<span class="section-chip section-chip--{CHIP[state]}">{partnerStateLabel(state)}</span>
	{#if problem}
		<span class="partner-problem" data-testid={`admin-partner-problem-${p.id}`}>
			<Icon name="exclamation-triangle" />
			{problem}
		</span>
	{/if}
{/snippet}

{#snippet runsCell(p: PartnerDto)}
	<span>{p.software || t('admin.partners.software_unknown', 'Unknown')}</span>
	{#if p.api_version}
		<small class="section-cell__sub">
			{t(
				'admin.partners.protocol_version',
				{ version: p.api_version },
				'Sharing protocol {{version}}'
			)}
		</small>
	{/if}
{/snippet}

{#snippet countsCell(p: PartnerDto)}
	{@render counts(p)}
{/snippet}

{#snippet endsCell(p: PartnerDto)}
	<span class="muted">
		{p.expires_at ? formatDate(p.expires_at) : t('admin.partners.no_end', 'No end date')}
	</span>
{/snippet}

{#snippet checkedCell(p: PartnerDto)}
	{#if busy.has(p.id)}
		<span class="muted">{t('admin.partners.working', 'Working…')}</span>
	{:else}
		<span class="muted">{coarseTimeAgo(p.checked_at)}</span>
		{#if p.last_error && p.last_ok_at}
			<small class="section-cell__sub">
				{t(
					'admin.partners.last_answered',
					{ when: coarseTimeAgo(p.last_ok_at) },
					'Last answered {{when}}'
				)}
			</small>
		{/if}
	{/if}
{/snippet}

{#snippet actionsCell(p: PartnerDto)}
	<ActionMenu
		items={actionsFor(p)}
		label={t('admin.partners.actions_for', { name: p.display_name }, 'Actions for {{name}}')}
		testId={`admin-partner-actions-${p.id}`}
	/>
{/snippet}

<div class="partner-list">
	{#if notes.size > 0}
		<div class="partner-list__notes">
			{#each notes as [id, note] (id)}
				<p
					class="section-result section-result--{note.kind}"
					role={note.kind === 'error' ? 'alert' : 'status'}
					data-testid="admin-partners-note"
				>
					{note.text}
				</p>
			{/each}
		</div>
	{/if}

	{#if partners.length === 0}
		{@render empty?.()}
	{:else}
		<DataTable
			variant="partners"
			rows={partners}
			rowKey={(p) => p.id}
			rowTestId={(p) => `admin-partner-${p.id}`}
			testId="admin-partners-table"
			columns={[
				{
					area: 'who',
					label: t('admin.partners.col_partner', 'Partner'),
					cell: whoCell,
					unlabelled: true
				},
				{
					area: 'status',
					label: t('admin.col_status', 'Status'),
					cell: statusCell,
					cellTestId: (p) => `admin-partner-status-${p.id}`
				},
				{ area: 'runs', label: t('admin.partners.col_runs', 'Runs'), cell: runsCell },
				{
					area: 'counts',
					label: t('admin.partners.col_use', 'Contacts and shares'),
					cell: countsCell,
					cellTestId: (p) => `admin-partner-counts-${p.id}`
				},
				{
					area: 'ends',
					label: t('admin.partners.col_ends', 'Ends'),
					cell: endsCell,
					cellTestId: (p) => `admin-partner-ends-${p.id}`
				},
				{
					area: 'checked',
					label: t('admin.partners.col_checked', 'Last checked'),
					cell: checkedCell,
					cellTestId: (p) => `admin-partner-checked-${p.id}`
				},
				{
					area: 'actions',
					label: t('admin.col_actions', 'Actions'),
					cell: actionsCell,
					unlabelled: true
				}
			]}
		/>
	{/if}
</div>

<!-- Suspend -->
<Modal
	open={suspendTarget !== null}
	title={t('admin.partners.suspend_title', 'Suspend partner')}
	onclose={() => !suspendAction.busy && (suspendTarget = null)}
>
	{#if suspendTarget}
		<div class="partner-dialog" data-testid="admin-partner-suspend-dialog">
			{#if suspendAction.error}
				<p class="form-error" role="alert" data-testid="admin-partner-suspend-error">
					{suspendAction.error}
				</p>
			{/if}
			<p>
				{t(
					'admin.partners.suspend_message',
					{ name: suspendTarget.display_name },
					'Nothing will be shared with {{name}} in either direction until you resume it. Nothing is deleted: contacts and shares are kept, and work again when you resume.'
				)}
			</p>
		</div>
	{/if}
	{#snippet footer()}
		<Button disabled={suspendAction.busy} onclick={() => (suspendTarget = null)}>
			{t('common.cancel', 'Cancel')}
		</Button>
		<Button
			variant="danger"
			disabled={suspendAction.busy}
			data-testid="admin-partner-suspend-submit"
			onclick={submitSuspend}
		>
			{t('admin.partners.action_suspend', 'Suspend')}
		</Button>
	{/snippet}
</Modal>

<!-- Edit name and end date -->
<Modal
	open={editTarget !== null}
	title={t('admin.partners.edit_title', 'Edit partner')}
	onclose={() => !editAction.busy && (editTarget = null)}
>
	{#if editTarget}
		<form
			id="admin-partner-edit-form"
			class="section-form"
			data-testid="admin-partner-edit-form"
			onsubmit={submitEdit}
		>
			{#if editAction.error}
				<p class="form-error" role="alert" data-testid="admin-partner-edit-error">
					{editAction.error}
				</p>
			{/if}
			<p class="muted section-mono partner-dialog__host">{editTarget.host}</p>
			<PartnerDetailFields
				bind:name={editName}
				bind:endDay={editEndDay}
				nameRequired
				disabled={editAction.busy}
				testIdPrefix="admin-partner-edit"
				oninput={editAction.clearError}
			/>
		</form>
	{/if}
	{#snippet footer()}
		<Button disabled={editAction.busy} onclick={() => (editTarget = null)}>
			{t('common.cancel', 'Cancel')}
		</Button>
		<!-- A plain button, not `Button`: it submits a form it sits outside
		     of (`form=`), which is what keeps Enter in a field working. -->
		<button
			type="submit"
			form="admin-partner-edit-form"
			class="btn btn-primary"
			disabled={editAction.busy || !editName.trim()}
			data-testid="admin-partner-edit-submit"
		>
			{editAction.busy ? t('common.saving', 'Saving…') : t('common.save', 'Save')}
		</button>
	{/snippet}
</Modal>

<!-- Remove -->
<Modal
	open={removeTarget !== null}
	title={t('admin.partners.remove_title', 'Remove partner')}
	onclose={() => !removeAction.busy && (removeTarget = null)}
>
	{#if removeTarget}
		<div class="partner-dialog" data-testid="admin-partner-remove-dialog">
			{#if removeAction.error}
				<p class="form-error" role="alert" data-testid="admin-partner-remove-error">
					{removeAction.error}
				</p>
			{/if}
			<p>
				{t(
					'admin.partners.remove_question',
					{ name: removeTarget.display_name, host: removeTarget.host },
					'Remove {{name}} ({{host}}) from your partner organizations?'
				)}
			</p>
			<p class="partner-dialog__warning">
				{t(
					'admin.partners.remove_warning',
					"Every share to and from this partner's people is withdrawn, their contacts are removed, and this cannot be undone."
				)}
			</p>
			<p class="muted">{t('admin.partners.remove_counts', 'At the moment:')}</p>
			{@render counts(removeTarget)}
		</div>
	{/if}
	{#snippet footer()}
		<Button disabled={removeAction.busy} onclick={() => (removeTarget = null)}>
			{t('common.cancel', 'Cancel')}
		</Button>
		<Button
			variant="danger"
			icon="trash"
			disabled={removeAction.busy}
			data-testid="admin-partner-remove-submit"
			onclick={submitRemove}
		>
			{t('admin.partners.action_remove', 'Remove partner')}
		</Button>
	{/snippet}
</Modal>

<style>
	.partner-list,
	.partner-dialog {
		display: flex;
		flex-direction: column;
		gap: var(--space-3);
		min-width: 0;
	}

	.partner-list p,
	.partner-dialog p,
	.partner-dialog__host {
		margin: 0;
	}

	/* The result lines, one per partner: closer to each other than to the
	   table under them, so they read as one group. */
	.partner-list__notes {
		display: flex;
		flex-direction: column;
		gap: var(--space-1);
	}

	.partner-dialog__warning {
		color: var(--color-error-text);
		font-weight: var(--weight-semibold);
	}

	.partner-who,
	.partner-counts {
		display: flex;
		flex-direction: column;
		min-width: 0;
	}

	.partner-who__name {
		font-weight: var(--weight-semibold);
		overflow-wrap: anywhere;
	}

	.partner-who__host {
		overflow-wrap: anywhere;
	}

	.partner-counts {
		font-size: var(--text-sm);
		font-variant-numeric: tabular-nums;
		white-space: nowrap;
	}

	.partner-problem {
		display: flex;
		align-items: baseline;
		gap: var(--space-1);
		margin-top: var(--space-1);
		color: var(--color-warning-text);
		font-size: var(--text-xs);
	}
</style>
