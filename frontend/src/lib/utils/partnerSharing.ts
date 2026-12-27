/**
 * Who gets "sharing with partner organizations" at all.
 *
 * Only where the operator switched the feature on, and never a guest: with
 * the feature off every one of its routes answers 404, and a guest is
 * answered 403 on all of them. So a surface shows nothing of the feature
 * and asks the server nothing unless this holds.
 *
 * One function because every member surface asks it: the user menu's
 * "Partner contacts" entry, the `/partners` page, the share dialog, the
 * card on `/shared-with-me` and the browser inside a share. Each had the
 * two conditions written out by itself, and the one that forgot the guest
 * would have been the one that showed a guest a page of refusals.
 *
 * The administrator's card (`components/admin/PartnerOrganizationsCard`)
 * asks only for the feature flag: who administers is decided by the page
 * it sits on.
 */
import { serverConfig } from '$lib/stores/serverConfig.svelte';
import { session } from '$lib/stores/session.svelte';

export function partnerSharingAvailable(): boolean {
	return serverConfig.features.partner_sharing && !session.isExternalUser;
}
