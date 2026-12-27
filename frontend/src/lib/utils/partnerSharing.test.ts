import { describe, it, expect, beforeEach } from 'vitest';
import { serverConfig } from '$lib/stores/serverConfig.svelte';
import { session } from '$lib/stores/session.svelte';
import { partnerSharingAvailable } from './partnerSharing';

function signedIn(isExternal: boolean) {
	session.me = { full: { user: { id: 'u1', is_external: isExternal } } } as never;
}

beforeEach(() => {
	serverConfig.features = { ...serverConfig.features, partner_sharing: true };
	signedIn(false);
});

describe('partnerSharingAvailable', () => {
	// Pin: the feature is the operator's to switch on, and a guest never
	// gets it. Every member surface asks this one function (the menu entry,
	// the contacts page, the share dialog, the received shares and their
	// browser), so a mistake here shows all of them to people the server
	// answers 404 or 403.
	it('is for members of a server that has the feature on, and nobody else', () => {
		expect(partnerSharingAvailable()).toBe(true);

		signedIn(true);
		expect(partnerSharingAvailable()).toBe(false);

		signedIn(false);
		serverConfig.features = { ...serverConfig.features, partner_sharing: false };
		expect(partnerSharingAvailable()).toBe(false);
	});
});
