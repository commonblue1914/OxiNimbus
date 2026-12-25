<!--
  Single-file renderer for one persistent notification (bell).

  Slice E's rendering path — reuses the AppShell bell's existing
  `.notif-item*` classes so it slots into the same dropdown as the
  transient toast rows. One switch on `row.kind`; a kind's block gets
  extracted to its own component only when it exceeds ~30 lines,
  needs local `$state`, or two kinds start sharing a sub-component.
  See `docs/plan/templated-messages.md § Rendering`.

  Click semantics:
   - Row body click        → navigate to the resource + mark-read
   - Anchor click (inner)  → same navigation, `stopPropagation` so
                             the outer click doesn't re-fire
   - Close button click    → delete the row, `stopPropagation`
-->
<script lang="ts">
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import UserVignette from '$lib/components/UserVignette.svelte';
	import Icon from '$lib/icons/Icon.svelte';
	import { t } from '$lib/i18n/index.svelte';
	import { isDiscussionKind, notificationHref, resourceHref } from '$lib/utils/notificationLinks';
	import type { FileDiscussionPayload, Notification, SharegrantedPayload } from '$lib/api/types';
	import { NOTIFICATION_KIND } from '$lib/api/types';
	import { notifications } from '$lib/composables/useNotifications.svelte';

	/** SvelteKit's `resolve()` is typed with compile-time route keys.
	 *  The bell's `href` is a runtime-computed path from the resource's
	 *  storage path, not a compile-time key — same pattern as
	 *  `AppShell::navHref`. Cast at one wrapper site rather than
	 *  scattering `@ts-expect-error` per callsite. */
	function runtimeResolve(href: string): string {
		// @ts-expect-error runtime-known path, not a literal typed route key
		return resolve(href);
	}

	interface Props {
		row: Notification;
		/** Called after the row-body click's mark-read/navigate — the
		 *  bell panel wraps this to close its dropdown on activation. */
		onactivate?: () => void;
		/**
		 * The row's own delete button. The bell dropdown needs it; the
		 * `/notifications` page does not, because there the row sits inside a
		 * `GestureList` that offers the same deletion as a swipe and as a hover
		 * button. Two crosses on one row is one too many, and they would be two
		 * code paths to the same API call.
		 */
		showClose?: boolean;
	}
	let { row, onactivate, showClose = true }: Props = $props();

	function formatPersistentTime(iso: string): string {
		try {
			return new Date(iso).toLocaleString();
		} catch {
			return '';
		}
	}

	function persistentIcon(kind: string): string {
		switch (kind) {
			case NOTIFICATION_KIND.SHARE_GRANTED:
				return 'user-plus';
			case NOTIFICATION_KIND.NEW_LOGIN_FROM_NEW_DEVICE:
				return 'shield-alt';
			case NOTIFICATION_KIND.JOB_COMPLETED_FOR_YOU:
				return 'check-circle';
			case NOTIFICATION_KIND.STORAGE_QUOTA_THRESHOLD:
				return 'database';
			case NOTIFICATION_KIND.COMMENT_MENTIONED:
			case NOTIFICATION_KIND.COMMENT_REPLIED:
				return 'comment';
			case NOTIFICATION_KIND.SUGGESTION_CREATED:
			case NOTIFICATION_KIND.SUGGESTION_DECIDED:
				return 'code-pull-request';
			default:
				return 'bell';
		}
	}

	// `resourceHref` lives in `$lib/utils/notificationLinks` (unit-tested there).

	/** The sentence for a discussion notification, before the file's name. */
	function discussionVerb(kind: string, p: FileDiscussionPayload): string {
		switch (kind) {
			case NOTIFICATION_KIND.COMMENT_MENTIONED:
				return t('notifications.comment_mentioned.verb', 'mentioned you on');
			case NOTIFICATION_KIND.COMMENT_REPLIED:
				return t('notifications.comment_replied.verb', 'replied on');
			case NOTIFICATION_KIND.SUGGESTION_CREATED:
				return t('notifications.suggestion_created.verb', 'suggested an edit to');
			default:
				return p.outcome === 'accepted'
					? t('notifications.suggestion_decided.accepted', 'accepted your suggested edit to')
					: t('notifications.suggestion_decided.rejected', 'rejected your suggested edit to');
		}
	}

	function onBodyClick(): void {
		const href = notificationHref(row.kind, row.payload);
		void notifications.markRead(row.id);
		onactivate?.();
		// `href` is a runtime path from the resource's storage
		// path — not a compile-time route key. `runtimeResolve`
		// wraps `resolve()` at a single site (lint rule looks for
		// the literal call, so we disable at the callsite).
		// eslint-disable-next-line svelte/no-navigation-without-resolve
		if (href) void goto(runtimeResolve(href));
	}

	function onBodyKeydown(e: KeyboardEvent): void {
		if (e.key === 'Enter' || e.key === ' ') {
			e.preventDefault();
			onBodyClick();
		}
	}

	function onAnchorClick(e: MouseEvent): void {
		// The <a> element handles navigation natively (letting the
		// browser go via <a href> preserves cmd-click / middle-click
		// semantics). Just mark-read + stop the outer click.
		e.stopPropagation();
		void notifications.markRead(row.id);
		onactivate?.();
	}

	function onCloseClick(e: MouseEvent): void {
		e.stopPropagation();
		void notifications.delete(row.id);
	}

	function onCloseKeydown(e: KeyboardEvent): void {
		if (e.key === 'Enter' || e.key === ' ') {
			e.preventDefault();
			e.stopPropagation();
			void notifications.delete(row.id);
		}
	}
</script>

<div
	class="notif-item notif-item--{row.kind}"
	role="button"
	tabindex="0"
	data-testid="notification-row"
	style:font-weight={row.read_at === null ? '500' : 'normal'}
	style:cursor="pointer"
	onclick={onBodyClick}
	onkeydown={onBodyKeydown}
>
	<span class="notif-item-icon">
		<Icon name={persistentIcon(row.kind)} />
	</span>
	<div class="notif-item-body">
		<div class="notif-item-text">
			{#if row.kind === NOTIFICATION_KIND.SHARE_GRANTED}
				{@const p = row.payload as unknown as SharegrantedPayload}
				{@const href = resourceHref(row.payload)}
				<UserVignette userId={p.granter_id} />
				<!-- eslint-disable-next-line svelte/no-useless-mustaches -->
				{' '}{t(
					'notifications.share_granted.verb',
					'shared'
				)}<!-- eslint-disable-next-line svelte/no-useless-mustaches -->
				{' '}
				{#if href}
					<!-- `runtimeResolve` wraps SvelteKit's `resolve()`
					     with the same `@ts-expect-error` pattern
					     AppShell uses — bell href is a runtime path,
					     not a compile-time route key. -->
					<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -->
					<a href={runtimeResolve(href)} onclick={onAnchorClick}>
						{p.resource_name ?? p.resource_type}
					</a>
				{:else}
					<strong>{p.resource_name ?? p.resource_type}</strong>
				{/if}
				<!-- eslint-disable-next-line svelte/no-useless-mustaches -->
				{' '}({p.role})
			{:else if isDiscussionKind(row.kind)}
				{@const p = row.payload as unknown as FileDiscussionPayload}
				{@const href = notificationHref(row.kind, row.payload)}
				<strong>{p.actor_name}</strong>
				<!-- eslint-disable-next-line svelte/no-useless-mustaches -->
				{' '}{discussionVerb(
					row.kind,
					p
				)}<!-- eslint-disable-next-line svelte/no-useless-mustaches -->
				{' '}
				{#if href}
					<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -->
					<a href={runtimeResolve(href)} onclick={onAnchorClick}>{p.file_name}</a>
				{:else}
					<strong>{p.file_name}</strong>
				{/if}
				{#if p.excerpt}
					<span class="notif-item-excerpt">“{p.excerpt}”</span>
				{/if}
			{:else}
				<!-- Generic fallback for kinds without their own template
				     yet (new_login_from_new_device, job_completed_for_you,
				     storage_quota_threshold — each waits for its
				     ingester to ship, see `docs/plan/templated-messages.md
				     § Deferred`). -->
				<span>
					{t('notifications.persistent.generic', { kind: row.kind }, `Notification (${row.kind}).`)}
				</span>
			{/if}
		</div>
		<div class="notif-item-time">{formatPersistentTime(row.created_at)}</div>
	</div>
	{#if showClose}
		<button
			type="button"
			class="notif-item-close"
			aria-label={t('common.delete', 'Delete')}
			onclick={onCloseClick}
			onkeydown={onCloseKeydown}
		>
			<Icon name="times" />
		</button>
	{/if}
</div>

<style>
	/*
	 * Row layout classes (`.notif-item`, `.notif-item-icon`,
	 * `.notif-item-body`, `.notif-item-text`, `.notif-item-time`)
	 * are inherited from AppShell's bell dropdown. Only the close
	 * button needs its own styling — everything else is styled
	 * by the parent panel.
	 *
	 * `:global()` needed because Svelte scopes styles per
	 * component; the button's class is applied to a real element
	 * in this component but interacts with the parent's `.notif-item`
	 * hover state.
	 */
	.notif-item-excerpt {
		display: block;
		margin-top: 0.15rem;
		color: var(--color-text-muted);
		font-weight: normal;
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}

	.notif-item-close {
		background: transparent;
		border: 0;
		padding: 0.25rem;
		margin-left: auto;
		color: var(--color-text-muted);
		border-radius: 4px;
		cursor: pointer;
		align-self: flex-start;
		font: inherit;
	}

	.notif-item-close:hover,
	.notif-item-close:focus-visible {
		background: var(--color-hover);
		color: var(--color-text);
	}
</style>
