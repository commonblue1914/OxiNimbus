/**
 * Whether the signed-in person administers any part of the organization:
 * an organization administrator, or the administrator of at least one
 * organizational unit.
 *
 * The account menu shows "Manage organization" and "Manage groups" by it.
 * The role alone cannot answer: a unit administrator is a plain user with
 * an assignment, which only the server knows. A failed lookup reads as
 * "no": hiding a link is harmless, and the pages themselves ask the server
 * again. Behaviour (one request for overlapping callers, nothing landing
 * after a sign-out): `FeatureSwitchStore`.
 */
import { fetchOrgAccess } from '$lib/api/endpoints/orgUnits';
import { FeatureSwitchStore } from './featureSwitch.svelte';

export const orgAccess = new FeatureSwitchStore(async () => (await fetchOrgAccess()).can_manage);
