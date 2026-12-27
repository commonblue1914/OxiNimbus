<script lang="ts">
	/**
	 * `/partner-shares/{id}/{folders…}`: inside a file or folder that a
	 * person at a partner organization shared with this person.
	 *
	 * Nothing shown here is stored on this server. Every listing is read
	 * from the partner now, every download comes from there, and an upload
	 * goes straight there: it is not kept, scanned or versioned here. The
	 * page says so in a line that is always on screen, because the rules of
	 * the ordinary file pages (trash, versions, virus scan) do not hold.
	 *
	 * Three things it does not do, on purpose:
	 *
	 * - It never shows a file. Content from another organization is only
	 *   ever downloaded (`<a download>`): no preview, no viewer, no image.
	 * - It never trusts a name. Item, person and organization names come
	 *   from the partner; they are rendered as text, and each one goes into
	 *   an address encoded by itself.
	 * - It never changes anything without a click, and never replaces a
	 *   file without asking first.
	 *
	 * The place inside the share is the address: the rest of the path is
	 * the folder names, top first. A refusal is shown where it happened,
	 * in the server's own words, with the one way forward the answer leaves
	 * (back to the list, up to the share's top, accept, or try again).
	 */
	import { tick } from 'svelte';
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	import { ApiError } from '$lib/api/client';
	import {
		acceptPartnerShare,
		browsePartnerShare,
		createPartnerShareFolder,
		partnerShareDownloadUrl,
		sharePath,
		uploadToPartnerShare,
		type PartnerShareListingDto
	} from '$lib/api/endpoints/partners';
	import Banner from '$lib/components/Banner.svelte';
	import Button from '$lib/components/Button.svelte';
	import ContentSection from '$lib/components/ContentSection.svelte';
	import DataTable from '$lib/components/DataTable.svelte';
	import EmptyState from '$lib/components/EmptyState.svelte';
	import PartnerBreadcrumb from '$lib/components/partners/browser/PartnerBreadcrumb.svelte';
	import {
		PARTNER_SHARE_ROUTE,
		folderNameProblem,
		namesInFolder,
		partnerShareParams,
		pathNames,
		sortedItems
	} from '$lib/components/partners/browser/partnerShares';
	import Icon from '$lib/icons/Icon.svelte';
	import { t } from '$lib/i18n/index.svelte';
	import { confirmDialog, promptDialog } from '$lib/stores/dialogs.svelte';
	import { withBase } from '$lib/utils/appPath';
	import { formatDate } from '$lib/utils/display';
	import { formatBytes } from '$lib/utils/format';
	import { latestRequest } from '$lib/utils/latestRequest';
	import { partnerErrorMessage } from '$lib/utils/partnerErrors';
	import { partnerSharingAvailable } from '$lib/utils/partnerSharing';

	const available = $derived(partnerSharingAvailable());
	const shareId = $derived(page.params.id ?? '');
	/** Where the address points inside the share, as the API takes it. */
	const path = $derived(sharePath(pathNames(page.params.path)));

	let listing = $state<PartnerShareListingDto | null>(null);
	let loading = $state(true);
	const loads = latestRequest();

	/** A listing that could not be read, and the one way forward it leaves. */
	interface Problem {
		/** The server's own sentence. */
		message: string;
		recovery: 'back' | 'top' | 'accept' | 'retry';
	}
	let problem = $state<Problem | null>(null);

	/**
	 * The server's sentence for a change it refused for good (403: the
	 * share was taken back, or is view-only now). Shown with the way back.
	 */
	let writeRefusal = $state<string | null>(null);

	function problemFor(e: unknown, atTop: boolean): Problem {
		const message = partnerErrorMessage(e);
		const status = e instanceof ApiError ? e.status : 0;
		// The partner took the share back, or sharing with it is paused:
		// nothing on this page will work until that changes.
		if (status === 403) return { message, recovery: 'back' };
		// That item is gone. The rest of the share may well still be there.
		if (status === 404) return { message, recovery: atTop ? 'back' : 'top' };
		// Not accepted yet: 412, and only 412 (pinned for the server in
		// `tests/multitenant/83_partner_sharing.hurl`). A 409 is a different
		// refusal (the item is in use at the partner) on a share that IS
		// accepted, so it must not offer Accept: it falls through below.
		if (status === 412) return { message, recovery: 'accept' };
		// The partner did not answer (503), the item is in use there (409),
		// or anything else that may pass.
		return { message, recovery: 'retry' };
	}

	/**
	 * Read what is at `at`. `quiet` keeps the listing on screen while it is
	 * read again after a change, instead of blanking the page.
	 */
	async function load(id: string, at: string, quiet = false) {
		const ctl = loads.next();
		if (!quiet) {
			loading = true;
			listing = null;
			writeRefusal = null;
		}
		problem = null;
		try {
			const dto = await browsePartnerShare(id, at);
			if (!loads.isCurrent(ctl)) return;
			listing = dto;
			known = { id, name: dto.share.name };
		} catch (e) {
			if (!loads.isCurrent(ctl)) return;
			listing = null;
			problem = problemFor(e, at === '');
		} finally {
			if (loads.isCurrent(ctl)) loading = false;
		}
	}

	/** After a change: read the folder again, if the person is still in it. */
	async function reloadIfStillAt(id: string, at: string) {
		if (shareId === id && path === at) await load(id, at, true);
	}

	// Nothing is asked of the server when the feature is off or the person
	// is a guest: every one of these calls would be refused.
	$effect(() => {
		if (available) void load(shareId, path);
	});

	/**
	 * What the share is called, from the last listing that could be read.
	 * The page keeps its title while the next folder loads and when the
	 * partner takes the share back while it is open: the sentence that says
	 * so then stands under the name of what it is about.
	 */
	let known = $state<{ id: string; name: string } | null>(null);
	const title = $derived(
		known?.id === shareId
			? known.name
			: t('partner_shares.browser_title', 'Shared by a partner organization')
	);

	/**
	 * Where these files are, and what can be done with them: always on
	 * screen, and true for what is on screen. One text for every share told
	 * the reader of a share they can only view about uploads they cannot
	 * make, and of a single file, about "these files".
	 */
	function storedAt({ share, item }: PartnerShareListingDto): string {
		const partner = { partner: share.partner_name };
		if (!item.is_folder) {
			return t(
				'partner_shares.stored_at_file',
				partner,
				'This file is stored at {{partner}}, not here. When you download it, it comes from there.'
			);
		}
		if (!share.can_write) {
			return t(
				'partner_shares.stored_at_view',
				partner,
				'These files are stored at {{partner}}, not here. You can download them, but not change them.'
			);
		}
		return t(
			'partner_shares.stored_at',
			partner,
			'These files are stored at {{partner}}. Uploads go straight there and are not kept or scanned here.'
		);
	}

	// ── The listing ─────────────────────────────────────────────────────

	interface Row {
		index: number;
		name: string;
		isFolder: boolean;
		size: number | null;
		modifiedAt: string | null;
		/** Where the item is inside the share, top first. */
		names: string[];
	}

	/** The folders down to the listing on screen. From the listing itself,
	 *  so a link never mixes one folder's names with another's address. */
	const here = $derived(listing ? pathNames(listing.path) : []);

	const rows = $derived.by<Row[]>(() => {
		const current = listing;
		if (!current) return [];
		if (!current.item.is_folder) {
			// One file: the only row. At the share's top the partner gives it
			// no name; the share's own name is the file's.
			return [
				{
					index: 0,
					name: current.item.name || current.share.name,
					isFolder: false,
					size: current.item.size ?? null,
					modifiedAt: current.item.modified_at ?? null,
					names: here
				}
			];
		}
		return sortedItems(current.children).map((child, index) => ({
			index,
			name: child.name,
			isFolder: child.is_folder,
			size: child.size ?? null,
			modifiedAt: child.modified_at ?? null,
			names: [...here, child.name]
		}));
	});

	// ── Accepting, when the share was opened before it was accepted ─────

	let accepting = $state(false);
	let acceptError = $state<string | null>(null);
	let browser = $state<HTMLElement | null>(null);

	/**
	 * Keep the keyboard on this page when the button that was pressed is
	 * taken away with what it belonged to ("Accept" once the share opens,
	 * "Close" on the list of uploads): without it the focus falls back to
	 * the top of the document.
	 */
	async function focusBrowser() {
		await tick();
		browser?.focus();
	}

	async function accept() {
		accepting = true;
		acceptError = null;
		try {
			await acceptPartnerShare(shareId);
		} catch (e) {
			acceptError = partnerErrorMessage(e);
			return;
		} finally {
			accepting = false;
		}
		await load(shareId, path);
		await focusBrowser();
	}

	async function closeUploads() {
		uploads = [];
		await focusBrowser();
	}

	// ── Changing what is there (only when the share allows it) ──────────

	/** Uploading and creating a folder need a folder to put things in. */
	const canWrite = $derived(!!listing && listing.share.can_write && listing.item.is_folder);

	/** Note a refused change; `true` when it is one that will not pass. */
	function noteRefusal(e: unknown, id: string, at: string): boolean {
		if (!(e instanceof ApiError) || e.status !== 403) return false;
		writeRefusal = partnerErrorMessage(e);
		// The share may be gone altogether: reading it again says so.
		void reloadIfStillAt(id, at);
		return true;
	}

	type UploadState = 'waiting' | 'uploading' | 'done' | 'kept' | 'failed';
	interface Upload {
		name: string;
		state: UploadState;
		/** Why it was not uploaded, in words. */
		message?: string;
	}

	let uploads = $state<Upload[]>([]);
	let uploading = $state(false);
	let fileInput = $state<HTMLInputElement | null>(null);

	/**
	 * The list of uploads already gives this refusal on the file's own line.
	 * It is said once: on that line, and on the page only when the list is
	 * closed (or when it was a new folder that was refused).
	 */
	const refusalInUploads = $derived(uploads.some((u) => u.message === writeRefusal));

	const uploadsSettled = $derived(
		uploads.filter((u) => u.state !== 'waiting' && u.state !== 'uploading').length
	);

	function uploadText(upload: Upload): string {
		switch (upload.state) {
			case 'waiting':
				return t('partner_shares.upload_waiting', 'Waiting');
			case 'uploading':
				return t('partner_shares.upload_running', 'Uploading…');
			case 'done':
				return t('partner_shares.upload_done', 'Uploaded');
			case 'kept':
				return t('partner_shares.upload_kept', 'Not uploaded: the file that is there was kept.');
			case 'failed':
				return upload.message ?? t('partner_shares.upload_failed', 'Not uploaded.');
		}
	}

	async function onPicked(e: Event) {
		const input = e.currentTarget as HTMLInputElement;
		const files = Array.from(input.files ?? []);
		// Empty the box, so picking the same file again is a change.
		input.value = '';
		const current = listing;
		if (files.length === 0 || !current || !canWrite || uploading) return;
		await uploadAll(current, files);
	}

	/** One file after another, into the folder that was on screen. */
	async function uploadAll(into: PartnerShareListingDto, files: File[]) {
		const id = into.share.id;
		const folder = pathNames(into.path);
		const at = sharePath(folder);
		// Kept up to date as files arrive, so a name picked twice is asked
		// about the second time.
		const taken = namesInFolder(into.children);
		uploading = true;
		writeRefusal = null;
		uploads = files.map((file) => ({ name: file.name, state: 'waiting' }));
		try {
			for (const [i, file] of files.entries()) {
				const upload = uploads[i];
				const inTheWay = taken.get(file.name);
				if (inTheWay === true) {
					upload.state = 'failed';
					upload.message = t(
						'partner_shares.upload_folder_in_the_way',
						'Not uploaded: a folder with this name is already here.'
					);
					continue;
				}
				if (inTheWay === false) {
					const replace = await confirmDialog({
						title: t('partner_shares.replace_title', 'Replace this file?'),
						message: t(
							'partner_shares.replace_message',
							{ name: file.name, partner: into.share.partner_name },
							'"{{name}}" is already in this folder at {{partner}}. Uploading replaces it there.'
						),
						confirmText: t('partner_shares.replace_confirm', 'Replace'),
						danger: true
					});
					if (!replace) {
						upload.state = 'kept';
						continue;
					}
				}
				upload.state = 'uploading';
				try {
					await uploadToPartnerShare(id, sharePath([...folder, file.name]), file);
				} catch (e) {
					upload.state = 'failed';
					upload.message = partnerErrorMessage(e);
					if (noteRefusal(e, id, at)) {
						// The files after it would be refused the same way.
						for (const rest of uploads.slice(i + 1)) {
							rest.state = 'failed';
							rest.message = upload.message;
						}
						break;
					}
					continue;
				}
				upload.state = 'done';
				taken.set(file.name, false);
				await reloadIfStillAt(id, at);
			}
		} finally {
			uploading = false;
		}
	}

	function newFolder() {
		const current = listing;
		if (!current || !canWrite) return;
		const id = current.share.id;
		const folder = pathNames(current.path);
		const at = sharePath(folder);
		void promptDialog({
			title: t('partner_shares.new_folder', 'New folder'),
			message: t(
				'partner_shares.new_folder_message',
				{ partner: current.share.partner_name },
				'The folder is created at {{partner}}.'
			),
			placeholder: t('partner_shares.new_folder_placeholder', 'Folder name'),
			confirmText: t('common.create', 'Create'),
			// A refusal stays in the dialog that asked, with what was typed.
			action: async (typed) => {
				const name = typed.trim();
				const refusal = folderNameProblem(name);
				if (refusal) throw new Error(refusal);
				try {
					await createPartnerShareFolder(id, sharePath([...folder, name]));
				} catch (e) {
					noteRefusal(e, id, at);
					// A plain error, so the dialog shows the server's sentence as written.
					throw new Error(partnerErrorMessage(e), { cause: e });
				}
				await reloadIfStillAt(id, at);
			}
		});
	}
</script>

<svelte:head><title>{title} · OxiNimbus</title></svelte:head>

<ContentSection {title}>
	{#snippet actions()}
		{#if canWrite}
			<Button
				icon="folder-plus"
				disabled={uploading}
				data-testid="partner-new-folder-btn"
				onclick={newFolder}
			>
				{t('partner_shares.new_folder', 'New folder')}
			</Button>
			<Button
				variant="primary"
				icon="cloud-upload-alt"
				disabled={uploading}
				data-testid="partner-upload-btn"
				onclick={() => fileInput?.click()}
			>
				{t('partner_shares.upload', 'Upload')}
			</Button>
		{/if}
	{/snippet}

	{#if !available}
		<EmptyState
			icon="lock"
			title={t(
				'partners.unavailable_title',
				'Sharing with partner organizations is not available here'
			)}
			hint={t(
				'partner_shares.unavailable_hint',
				'Ask your administrator if you expected to find something here.'
			)}
		/>
	{:else}
		<!-- `tabindex="-1"`: reachable by `focus()` (see `focusBrowser`), never a
		     stop of its own in the tab order. -->
		<div class="partner-browser" bind:this={browser} tabindex="-1" data-testid="partner-browser">
			{#if canWrite}
				<input
					bind:this={fileInput}
					type="file"
					multiple
					hidden
					data-testid="partner-upload-input"
					onchange={onPicked}
				/>
			{/if}

			{#if uploads.length > 0}
				<section
					class="section-card partner-browser__uploads"
					aria-live="polite"
					data-testid="partner-uploads"
				>
					<h2>
						{uploading
							? t(
									'partner_shares.uploads_progress',
									{ done: uploadsSettled, total: uploads.length },
									'Uploading: {{done}} of {{total}} done'
								)
							: t('partner_shares.uploads_title', 'Uploads')}
					</h2>
					<ul class="partner-browser__upload-list">
						{#each uploads as upload, i (i)}
							<li class="partner-browser__upload" data-testid={`partner-upload-${i}`}>
								<span class="partner-browser__upload-name">{upload.name}</span>
								<span
									class="partner-browser__upload-state"
									class:partner-browser__upload-state--failed={upload.state === 'failed'}
								>
									{uploadText(upload)}
								</span>
							</li>
						{/each}
					</ul>
					{#if !uploading}
						<div class="section-card__actions">
							<Button
								small
								data-testid="partner-uploads-close-btn"
								onclick={() => void closeUploads()}
							>
								{t('common.close', 'Close')}
							</Button>
						</div>
					{/if}
				</section>
			{/if}

			{#if loading}
				<p class="muted">{t('common.loading', 'Loading…')}</p>
			{:else if problem}
				{#if problem.recovery === 'accept'}
					<EmptyState
						icon="oxiimport"
						title={problem.message}
						hint={t(
							'partner_shares.accept_hint',
							'Accept it to open it. Nothing is read from the partner organization before you accept.'
						)}
					>
						{#if acceptError}
							<p
								class="section-result section-result--error"
								role="alert"
								data-testid="partner-accept-error"
							>
								{acceptError}
							</p>
						{/if}
						<Button
							variant="primary"
							disabled={accepting}
							data-testid="partner-accept-btn"
							onclick={() => void accept()}
						>
							{t('partner_shares.accept', 'Accept')}
						</Button>
					</EmptyState>
				{:else}
					<EmptyState icon="exclamation-circle" title={problem.message} error>
						{#if problem.recovery === 'back'}
							<a
								class="btn btn-secondary"
								href={resolve('/shared-with-me')}
								data-testid="partner-back-link"
							>
								{t('partner_shares.back_to_list', 'Back to Shared with me')}
							</a>
						{:else if problem.recovery === 'top'}
							<a
								class="btn btn-secondary"
								href={resolve(PARTNER_SHARE_ROUTE, partnerShareParams(shareId))}
								data-testid="partner-top-link"
							>
								{t('partner_shares.to_top', 'Go to the top of this share')}
							</a>
						{:else}
							<Button data-testid="partner-retry-btn" onclick={() => void load(shareId, path)}>
								{t('common.retry', 'Try Again')}
							</Button>
						{/if}
					</EmptyState>
				{/if}
			{:else if listing}
				{@const share = listing.share}
				<PartnerBreadcrumb shareId={share.id} shareName={share.name} names={here} />

				<Banner
					severity="info"
					icon="info-circle"
					body={storedAt(listing)}
					testid="partner-share-notice"
				/>

				{#if writeRefusal && !refusalInUploads}
					<p
						class="section-result section-result--error partner-browser__refusal"
						role="alert"
						data-testid="partner-write-refused"
					>
						<span>{writeRefusal}</span>
						<a href={resolve('/shared-with-me')}>
							{t('partner_shares.back_to_list', 'Back to Shared with me')}
						</a>
					</p>
				{/if}

				{#if rows.length === 0}
					<EmptyState
						icon="folder-open"
						title={t('partner_shares.empty_folder', 'This folder is empty.')}
					/>
				{:else}
					{#snippet nameCell(r: Row)}
						<span class="partner-browser__item">
							<span class="partner-browser__icon">
								<Icon
									name={r.isFolder ? 'folder' : 'file'}
									title={r.isFolder
										? t('partner_shares.kind_folder', 'Folder')
										: t('partner_shares.kind_file', 'File')}
								/>
							</span>
							{#if r.isFolder}
								<a
									class="partner-browser__name"
									href={resolve(PARTNER_SHARE_ROUTE, partnerShareParams(share.id, r.names))}
									data-testid={`partner-item-link-${r.index}`}
								>
									{r.name}
								</a>
							{:else}
								<span class="partner-browser__name">{r.name}</span>
							{/if}
						</span>
					{/snippet}

					{#snippet sizeCell(r: Row)}
						<!-- A folder has no size. The dash says so, as in the
						     ordinary lists: on a phone the cell carries its label,
						     and "Size" with nothing after it reads as a fault. -->
						<span class="muted">
							{!r.isFolder && r.size !== null ? formatBytes(r.size) : '—'}
						</span>
					{/snippet}

					{#snippet modifiedCell(r: Row)}
						<span class="muted">{formatDate(r.modifiedAt) || '—'}</span>
					{/snippet}

					{#snippet actionsCell(r: Row)}
						{#if !r.isFolder}
							<!-- A download and nothing else: content from another
							     organization is never opened or shown from here.
							     `rel="external"` keeps the app's router out of it. -->
							<a
								class="btn btn-secondary btn-sm partner-browser__download"
								href={withBase(partnerShareDownloadUrl(share.id, sharePath(r.names)))}
								download={r.name}
								rel="external"
								aria-label={t(
									'partner_shares.download_named',
									{ name: r.name },
									'Download {{name}}'
								)}
								data-testid={`partner-item-download-${r.index}`}
							>
								<Icon name="download" />
								{t('common.download', 'Download')}
							</a>
						{/if}
					{/snippet}

					<DataTable
						variant="partner-items"
						{rows}
						rowKey={(r) => r.name}
						rowTestId={(r) => `partner-item-${r.index}`}
						testId="partner-items-table"
						columns={[
							{
								area: 'name',
								label: t('files.name', 'Name'),
								cell: nameCell,
								unlabelled: true
							},
							{ area: 'size', label: t('files.size', 'Size'), cell: sizeCell },
							{ area: 'modified', label: t('files.modified', 'Modified'), cell: modifiedCell },
							{
								area: 'actions',
								label: t('partner_shares.col_actions', 'Actions'),
								cell: actionsCell,
								unlabelled: true
							}
						]}
					/>
				{/if}
			{/if}
		</div>
	{/if}
</ContentSection>

<style>
	.partner-browser {
		display: flex;
		flex-direction: column;
		gap: var(--space-4);
		min-width: 0;
	}

	/* The trail and the notice bring their own bottom margin for pages
	   that stack without a gap; here the gap already spaces them. */
	.partner-browser :global(.breadcrumb),
	.partner-browser :global(.banner) {
		margin-bottom: 0;
	}

	.partner-browser__uploads .section-card__actions {
		margin-top: var(--space-3);
	}

	.partner-browser__upload-list {
		display: flex;
		flex-direction: column;
		gap: var(--space-2);
		margin: 0;
		padding: 0;
		list-style: none;
	}

	/* The name, then what became of it: side by side when there is room,
	   the state under the name when there is not. */
	.partner-browser__upload {
		display: flex;
		flex-wrap: wrap;
		align-items: baseline;
		justify-content: space-between;
		gap: var(--space-1) var(--space-3);
	}

	.partner-browser__upload-name {
		min-width: 0;
		font-weight: var(--weight-semibold);
		overflow-wrap: anywhere;
	}

	.partner-browser__upload-state {
		color: var(--color-text-muted);
		font-size: var(--text-sm);
	}

	.partner-browser__upload-state--failed {
		color: var(--color-error-text);
	}

	.partner-browser__refusal {
		display: flex;
		flex-wrap: wrap;
		gap: var(--space-1) var(--space-3);
		margin: 0;
	}

	/* `.btn` fills its line when it is a link: as wide as its label here. */
	.partner-browser__download {
		display: inline-flex;
	}

	.partner-browser__refusal a,
	a.partner-browser__name {
		color: var(--color-accent-text);
	}

	.partner-browser__item {
		display: flex;
		align-items: baseline;
		gap: var(--space-2);
		min-width: 0;
	}

	.partner-browser__icon {
		flex-shrink: 0;
		color: var(--color-text-muted);
	}

	.partner-browser__name {
		min-width: 0;
		/* A name from elsewhere can be one long word: break it instead of
		   widening the table. */
		overflow-wrap: anywhere;
	}
</style>
