# Frontend components

Every reusable piece of the SvelteKit app, in one list.

**Why this file exists:** the frontend's recurring failure is not a missing
component, it is a *second* one. Three right-click menus, two boot splashes,
three hand-rolled swipe-to-delete rows — each written because nobody knew the
first existed. So: **read this before building any UI, and add to it when you
build something reusable.** A component that is not listed here will be
rewritten by the next person.

For *how a surface should behave* — where action buttons sit, where a
dialog's errors are rendered — see
[UI Conventions](/architecture/ui-conventions). This file is the inventory;
that one is the norms.

Two rules follow from that:

- **Reuse beats writing.** If something here is 80% right, extend it with a
  prop. One component with a flag is better than two that drift.
- **Generalise on the second caller, not the third.** When a second surface
  needs the same behaviour, move it into `lib/components/` *then* — not after
  the third copy has grown its own bugs.

Paths are relative to `frontend/src/lib/`. Components with inline
`#[cfg(test)]`-equivalent coverage have a sibling `*.test.ts`.

## Layout & chrome

| Component | What it is |
| --- | --- |
| `components/AppShell.svelte` | The app frame: sidebar, top bar, bell, user controls, mobile footer. Everything persistent across routes mounts here — including the player, so audio survives navigation. |
| `components/MobileNav.svelte` | The bottom footer at phone widths: Files · Media · Player · Notifications · Account. Entries are links to routes, never overlays (an overlay has no history entry, so the Android back gesture leaves it open). |
| `components/BrandMark.svelte` | The colour mark + product name. Shared by the sidebar header and the public-share page. |
| `components/BrandLogo.svelte` | The OxiNimbus mark in colour (blue cloud, white N), inline with per-instance gradient ids. The one copy the sidebar, sign-in pages and About dialog draw; static files and Askama pages keep literal copies that `BrandLogo.test.ts` checks. |
| `components/AppSplash.svelte` | The one "nothing to show yet" screen, full-viewport and centred. Its twin in `app.html` covers the pre-hydration wait. |
| `components/LoaderMark.svelte` | The brand mark with two dashes orbiting it, for a wait long enough to deserve the logo rather than a bare spinner. |
| `components/ContentSection.svelte` | The sectioned-page frame: flex-column wrapper + the sticky header (title left, `actions` snippet right). Used by the admin panel and by every My Profile section, which is what keeps the two looking alike. Imports `styles/ported/section.css` itself, so a page cannot render it unstyled. |
| `components/SkeletonList.svelte` | Row placeholders while a list loads. |
| `components/EmptyState.svelte` | Icon + title + message for an empty or failed surface. Error icons use `--color-error-text`; `--color-danger-text` is white in both themes and vanished on light. |
| `components/Banner.svelte` | The only banner component. Read-only notices, ops advisories, degraded-mode warnings. |
| `components/Toaster.svelte` | Transient toasts from `stores/ui`. |

## Lists, rows & gestures

| Component | What it is |
| --- | --- |
| `components/GestureList.svelte` | **The row-gesture component.** A list whose rows reorder by grip (pointer events, so it works on touch), act on a left or right swipe, offer those same actions as buttons on hover, and report a tap and a long press. Capabilities are declared per list: `reorderCapable`, and one `SwipeAction` per direction — passing the action *is* the capability, so a flag and a handler cannot disagree. Each action reaches the user by the route their pointer has: swipe on touch, button on hover, and the button is also what gives it to the keyboard. Tones are `danger` (red) and `add` (blue) — not green, which red/green colour blindness collapses — and every backing carries its icon **and** its label, so colour is never the only channel. Used by the player queue, a playlist's tracks and the notification feed. Requires every row rendered, so not for a virtualised list. |
| `components/ResourceList.svelte` | The files/photos/shares table and grid: selection, sorting, grouping, context actions, drag-and-drop, virtualisation. The biggest component in the app; extend it rather than starting a list from scratch. |
| `components/VirtualList.svelte` | Windowing for uniform row heights. |
| `components/VirtualRows.svelte` | Windowing for rows that declare their own height (the photo timeline mixes headers and content). |
| `components/ListToolbar.svelte` | Sort / group / filter controls above a list. |
| `components/DisplayModeControls.svelte` | List-vs-grid and density toggles. |
| `components/ActionBar.svelte` | Two-slot bar above a `ResourceList`: page actions on the left, batch actions on the right. |
| `components/ActionMenu.svelte` | A "⋮" trigger and its menu, for table rows whose action column outgrew icons. |
| `components/ContextMenu.svelte` | **The** right-click menu: scrim, viewport clamping, keyboard navigation, danger entries via `ConfirmButton`, `href` entries as downloads. Everything is resolved by the caller — no per-item predicates. |

## Dialogs & inputs

| Component | What it is |
| --- | --- |
| `components/Modal.svelte` | The dialog shell: backdrop, focus handling, title, footer slot. |
| `components/DialogHost.svelte` | Renders `stores/dialogs` — app-wide confirm and prompt dialogs, so no page hand-rolls one. |
| `components/Button.svelte` | `primary` / `secondary` / `danger`, with icon and `small` variants. |
| `components/ConfirmButton.svelte` | Arms on the first click, runs on the second, swapping its label for "Confirm" in between. The destructive-action pattern everywhere. |
| `components/AboutDialog.svelte` | Version, build and licence information. |
| `components/MoveDialog.svelte` | Destination picker for move and copy, filtered to drives the caller can create in. |
| `components/DrivePicker.svelte` | Drive selector, for forms that target one. |
| `components/ShareDialog.svelte` | Grants, link shares, expiry and permissions for one resource. |
| `components/DedupSiblingsDialog.svelte` | The delete-UX chooser for a photo whose blob has other visible references. |
| `components/UploadConflictDialog.svelte` | Pre-upload conflict resolver showing new/identical/conflicting items with Skip, Replace (or Replace if newer), and Keep both controls. |
| `components/LanguageSelect.svelte` | Locale picker over the 16 bundled locales. |
| `components/QuotaEditor.svelte` | The storage-cap modal, shared by both admin surfaces that change one. |
| `components/CommandPalette.svelte` | ⌘K command palette. |

## Identity

| Component | What it is |
| --- | --- |
| `components/UserVignette.svelte` | Avatar + name + email + internal/external badge; resolves the profile lazily and cached. For share and recipient lists. |
| `components/UserAvatar.svelte` | The circle alone, for surfaces with no room for a name. |
| `components/SelfAvatar.svelte` | The signed-in user's own avatar. |
| `components/GroupVignette.svelte` | The same chip for a group subject, with its member count. |
| `components/OwnerAvatarStack.svelte` | Overlapping avatars for a drive's members. |
| `components/UserMenuContent.svelte` | The account menu's contents, shared by the top-bar dropdown and the mobile account page. |

## Media & editors

| Component | What it is |
| --- | --- |
| `components/MusicPlayer.svelte` | The app's player: the `<audio>` element (above the router, so playback survives navigation), the top-bar trigger and the popover holding `PlayerPanel`. |
| `components/PlayerPanel.svelte` | The player's controls — now playing, transport, progress, volume, queue. Placement is the caller's business: the popover and `/player` render the same component. |
| `components/PhotoLightbox.svelte` | Full-screen photo and video viewer, shared by the timeline, People and Places. |
| `components/PeopleView.svelte` | Face clusters from `GET /api/people`, drilling into the lightbox. |
| `components/PlacesMap.svelte` | Geotagged photos on a self-hosted MapLibre map, with server-side clusters. |
| `components/FileViewer.svelte` | Inline preview for a file by type. |
| `components/PdfPreview.svelte` | PDF.js canvas fallback used by `FileViewer` when native PDF viewing is unavailable. Owns cancellation and cleanup of its loading task, page renders and worker. |
| `components/CollabEditor.svelte` | CodeMirror 6 + Yjs collaborative markdown editing. |
| `components/WopiEditor.svelte` | The WOPI iframe host for Office documents. |
| `components/comments/CommentsPanel.svelte` | **The discussion beside a file**: comment threads and suggested edits, loaded from the file id alone and refreshed every 20 s while open. One panel for the viewer and the `/discussion/{id}` page a notification opens, so the two never behave differently. |
| `components/comments/CommentThread.svelte` | One thread: quote, version note, comments, and the reply / edit / delete / resolve controls the server says the caller may use. Errors show in the thread and keep a typed reply. |
| `components/comments/CommentComposer.svelte` | The comment text box with `@mention` suggestions (directory search, keyboard-driven, Ctrl/⌘+Enter sends). Used for new threads, replies, edits and a suggestion's note — write a mention box once. |
| `components/comments/SuggestionDetail.svelte` | One suggested edit: diff, how it stands against the file now, accept / reject / withdraw / update. Explains a refused accept in place. |
| `components/comments/SuggestionEditor.svelte` | Writing or updating a suggested edit: a plain textarea over the whole text (keeps the file's line endings and the 1 MB cap) plus the note. |

## Notifications

| Component | What it is |
| --- | --- |
| `components/NotificationRow.svelte` | One persistent (bell) notification, rendered the same in the dropdown and on `/notifications`. |
| `components/TransientNotificationRow.svelte` | The same shape for a toast that has not been persisted. |

## Admin

| Component | What it is |
| --- | --- |
| `components/DataTable.svelte` | **The table chrome every section table shares**: wrapper, header row, and the card-mode plumbing that stacks a table into cards at phone width. A column carries its own cell snippet, so the component writes `data-area` and `data-label` on every `<td>` — the attributes the sessions table got wrong twice by hand. Callers: `SessionsTable`, the app-password list. `cellClass` must be a GLOBAL class, since the `<td>` belongs to this component. |
| `components/SessionsTable.svelte` | The signed-in sessions table. TWO callers — the admin panel (`showUser`) and My Profile (no user column) — over the same `SessionsPageDto` rows. Fetching and filtering stay with the caller: presentation is shared, authority is not. |
| `components/SessionsFilters.svelte` | That table's header controls: the show-revoked toggle, refresh, and the admin-only user filter. Shared for the same reason — the two were a checkbox and a toggle until this made them one control. |
| `components/AdminJobsPanel.svelte` | The Jobs tab: registered jobs, run history, findings per run. |
| `components/AdminDrivePoliciesPanel.svelte` | Default Personal and Shared drive policies. |
| `components/DrivePoliciesModal.svelte` | Policy editor for one drive. |
| `components/PolicyList.svelte` | The list-of-toggles both policy surfaces are built from. |
| `components/admin/JobParamsDialog.svelte` | Trigger dialog built entirely from `JobSummary.parameters`, so it carries no per-job knowledge. |
| `components/admin/SecureViewSettingsCard.svelte` | The organization's secure view switch (view-only sharing), saved on toggle, refusals shown in the card. Sits on the Drive Policies tab. |
| `components/admin/CommentSettingsCard.svelte` | The organization's comments switch, same shape as the secure view card beside it (saved on toggle, refusals in the card). On by default; off hides discussions without deleting them. |

## Organization (delegated administration)

Used by `/organization`, the page for organization administrators and unit
administrators alike. What a caller may do comes from the server on every
row (`can_manage`, `managed_from_above`); these components draw it and never
work it out. Rules: `delegated-administration.md`.

| Component | What it is |
| --- | --- |
| `components/organization/OrgPeoplePanel.svelte` | The people of one unit (or of no unit): search, include the units below, add a person, and per row move, set storage, sign out, turn off or on. Turning off asks who looks after the files. |
| `components/organization/OrgGroupsPanel.svelte` | The groups that belong to one unit: create, rename, move, delete. Members are edited on `/groups`, which it links to. |
| `components/organization/OrgAdminsPanel.svelte` | Who administers one unit. Appointing and removing are offered only for a unit the caller manages from above. |
| `components/organization/OrgLimitsPanel.svelte` | A unit's default storage and its limit, each shown with the value in force after inheritance. Edits go through `QuotaEditor`. |
| `components/organization/OrgPersonPicker.svelte` | Search-and-pick one person among those the caller can see. Used for a new administrator and for the person who takes over files. |
| `components/organization/orgFormat.ts` | `personLabel`, `storageLabel`, `usagePercent`, `unitOptions` (the indented unit list every unit `<select>` uses, here and on `/groups`). |

## Sharing with partner organizations

Four surfaces of one feature, all absent unless the operator switched it on
(`serverConfig.features.partner_sharing`) and, for members, never shown to a
guest: `utils/partnerSharing` is the one place that rule is written. Server
refusals in this feature are sentences for the person, shown as written
through `utils/partnerErrors` rather than `errorMessage`. Names of people,
organizations and items come from another organization and are rendered as
text only. Design: `partner-sharing.md`.

| Component | What it is |
| --- | --- |
| `components/admin/PartnerOrganizationsCard.svelte` | The administrator's partner list on the Drive Policies tab: owns the list, loads it once, and renders nothing (and asks nothing) when the feature is off. |
| `components/admin/partners/PartnerAddressSection.svelte` | The address partners know this organization by, with Copy, the "Change" form behind a warning, and the ready-made entry for a partner that runs OpenCloud. |
| `components/admin/partners/PartnerAddForm.svelte` | Approve an organization. Stays visible but disabled, with the reason, when nothing can be added. |
| `components/admin/partners/PartnerTable.svelte` | The partner list and its row menu: check now, suspend or resume, edit, remove. Suspend and remove ask in a dialog first. |
| `components/admin/partners/PartnerDetailFields.svelte` | The name and end-date fields, shared by the add form and the edit dialog so the two cannot drift. |
| `components/admin/partners/partnerFormat.ts` | `partnerState` (active / suspended / ended), `lastCheckProblem`, and the end-date helpers `endOfDayIso`, `endDayProblem`, `dayOf`. |
| `components/partners/contacts/PartnerContactsCard.svelte` | A member's contacts at partner organizations on `/partners`, with removal on a confirming click. |
| `components/partners/contacts/PartnerInvitesSection.svelte` | "Invite someone" and the invitations nobody has answered yet: two cards that share the count of open invitations. |
| `components/partners/contacts/PartnerInviteResult.svelte` | A new invitation's code, shown this once, with the link as text to copy (never an anchor). |
| `components/partners/contacts/PartnerInviteArrival.svelte` | The question an invitation link opens: Accept or Not now. Opening the link accepts nothing. |
| `components/partners/contacts/PartnerAcceptCard.svelte` | Accept an invitation from a pasted code. |
| `components/partners/contacts/PartnerPanel.svelte` | The highlighted panel for something that waits for the person and has buttons (`Banner` is text only). `focusOnMount` for a panel that takes the place of what was just pressed. |
| `components/partners/contacts/partnerContactsFormat.ts` | `contactLabel`, `contactPartnerLabel` (how a contact and their organization are named, here and in the share dialog), `inviteExpiryLabel`, `isWebLink`, `hostToShow`, and reading an invitation out of an address. |
| `components/partners/share/PartnerBadge.svelte` | The small "Partner" mark beside a person at a partner organization, in the share dialog's results, queue and access list, and on a share with such a person on "Shared by me" (`/shared`). |
| `components/partners/PartnerSharesPanel.svelte` | "Shared by partner organizations", the card above the list on `/shared-with-me`: accept, decline, open, remove. Draws nothing when nothing was received. |
| `components/partners/browser/PartnerBreadcrumb.svelte` | The trail inside a partner's share, drawn from the names in the address. Not `FolderBreadcrumb`, which asks this server for ancestors by id; it borrows the same `breadcrumb-*` styles. |
| `components/partners/browser/partnerShares.ts` | What the card and the browser (`/partner-shares/{id}/…`) share: route parameters for a place inside a share, `sharedByLabel` (also the bell's wording), `accessLabel`, `folderNameProblem`, `sortedItems`. |

## Navigation helpers

| Component | What it is |
| --- | --- |
| `components/FolderBreadcrumb.svelte` | The ancestor trail with its root icon (drive / share / link), a right-click menu per crumb, and a `reloadToken` for callers that mutate the tree. |

## Not components, but check here before writing one

- **`composables/`** — reusable rune logic: `useSelection` (range and toggle
  selection), `useVirtualWindow`, `useOwnerCache`, `useAsyncAction`,
  `useArmedConfirm`, `useNotifications`, `useTopic` / `useFolderTopic` /
  `useJobTopic` (message-bus subscriptions), `useReconnect`, `lazyComponent`.
- **`stores/`** — global reactive state: `session`, `ui`, `theme`,
  `preferences`, `dialogs`, `drives`, `files`, `player`, `serverConfig`,
  `serverStatus`, `adminAdvisories`, `secureView` (is view-only sharing on,
  for the surfaces that offer the role), `orgAccess` (does this person
  administer a unit, for the user menu's organization and groups links).
- **`utils/`** — DOM and data helpers, including `dragAutoScroll` (edge
  auto-scroll, shared by the files browser's drag-and-drop and
  `GestureList`'s pointer drag), `menuKeyboard`, `dragModifiers`, `errors`,
  `appPath`, `grantFormat` (`shareRoles()`: the one role list for every
  sharing surface), `secureView` (which shares are view-only), `clipboard`
  (`copyText`: copy and say how it went), `partnerSharing` (who gets
  sharing with partner organizations at all), `partnerErrors` (a refusal
  of that feature, in the server's words), `partnerContacts` (partner
  contacts as a sharing surface offers them: matching, the two roles).
- **`icons/Icon.svelte`** — the only way to render an icon; names come from
  the generated Font Awesome registry.

## Adding a component

1. Put it in `lib/components/` (or `lib/components/admin/` for admin-only).
2. Open it with a comment saying what it is and **why it exists** — the
   duplication it prevents, the bug it was extracted after. The existing
   files do this; it is what makes the next person reuse instead of rewrite.
3. Scoped `<style>` with BEM class names, colours only via `var(--*)`.
4. Add a row to the table above in the same commit.
5. Pin the behaviour that would regress silently in a sibling `*.test.ts`.
   For anything gesture- or geometry-driven, give the test real rects —
   jsdom's are all zero.
