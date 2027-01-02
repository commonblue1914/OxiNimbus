import { it, expect, vi, beforeEach } from 'vitest';
import { render, screen, fireEvent, waitFor } from '@testing-library/svelte';
import { buildSelfMe } from '../profileTestFixtures';

// `vi.mock` / `vi.hoisted` are hoisted per module, so the mock wiring stays
// in each spec; only the session SHAPE is shared (see profileTestFixtures).
const { session, ui } = vi.hoisted(() => {
	const me = {
		full: {
			user: {
				id: '1',
				username: 'admin',
				email: 'a@x.test',
				given_name: 'A',
				family_name: 'B',
				role: 'admin',
				is_external: false
			},
			storage_used_bytes: 100,
			storage_quota_bytes: 1000,
			has_password: true
		}
	};
	return {
		session: { loaded: true, load: vi.fn(), me, user: me.full.user },
		ui: { notify: vi.fn() }
	};
});
vi.mock('$lib/stores/session.svelte', () => ({ session }));
vi.mock('$lib/stores/ui.svelte', () => ({ ui }));
vi.mock('$lib/stores/dialogs.svelte', () => ({ confirmDialog: vi.fn() }));
vi.mock('$lib/utils/errors', () => ({ errorToast: vi.fn() }));
// Auth-method state is read from `serverConfig.auth.*`, whose singleton
// defaults already match what these specs expect (`password.enabled: true`,
// OIDC off) — so no auth-endpoint behaviour needs mocking, only the module.
vi.mock('$lib/api/endpoints/auth', () => ({
	fetchMe: vi.fn(),
	startOidcLink: vi.fn(),
	unlinkOidc: vi.fn()
}));
vi.mock('$lib/api/endpoints/profile', () => ({
	changePassword: vi.fn(),
	createAppPassword: vi.fn(),
	isAutoAppPassword: () => false,
	listAppPasswords: vi.fn(),
	deleteAppPassword: vi.fn(),
	updateAvatar: vi.fn(),
	updateProfile: vi.fn()
}));

import { fetchMe } from '$lib/api/endpoints/auth';
import * as profile from '$lib/api/endpoints/profile';
import ProfilePage from './+page.svelte';

const m = (fn: unknown) => fn as ReturnType<typeof vi.fn>;

beforeEach(() => {
	vi.clearAllMocks();
	session.loaded = true;
	const me = buildSelfMe();
	session.me = me;
	session.user = me.full.user;
	m(profile.listAppPasswords).mockResolvedValue([]);
	m(profile.updateProfile).mockResolvedValue(undefined);
});

it('rejects a mismatched password change without calling the API', async () => {
	render(ProfilePage);
	await screen.findByTestId('profile-password-form');
	await fireEvent.input(screen.getByTestId('profile-current-password-input'), {
		target: { value: 'old' }
	});
	await fireEvent.input(screen.getByTestId('profile-new-password-input'), {
		target: { value: 'new1' }
	});
	await fireEvent.input(screen.getByTestId('profile-confirm-password-input'), {
		target: { value: 'new2' }
	});
	await fireEvent.click(screen.getByTestId('profile-update-password-btn'));
	expect(profile.changePassword).not.toHaveBeenCalled();
});

it('changes the password when the confirmation matches', async () => {
	m(profile.changePassword).mockResolvedValue(undefined);
	render(ProfilePage);
	await screen.findByTestId('profile-password-form');
	await fireEvent.input(screen.getByTestId('profile-current-password-input'), {
		target: { value: 'OldPassword1!' }
	});
	await fireEvent.input(screen.getByTestId('profile-new-password-input'), {
		target: { value: 'NewPassword1!' }
	});
	await fireEvent.input(screen.getByTestId('profile-confirm-password-input'), {
		target: { value: 'NewPassword1!' }
	});
	await fireEvent.click(screen.getByTestId('profile-update-password-btn'));
	await waitFor(() => expect(profile.changePassword).toHaveBeenCalled());
});

// An account created by invitation has no password, and the card that could
// set one was hidden for exactly those accounts.
it('lets an account without a password set its first one', async () => {
	const me = buildSelfMe();
	me.full.has_password = false;
	session.me = me;
	m(profile.changePassword).mockResolvedValue(undefined);
	m(fetchMe).mockResolvedValue(null);
	render(ProfilePage);
	await screen.findByTestId('profile-password-form');
	expect(screen.queryByTestId('profile-current-password-input')).toBeNull();
	for (const field of ['new', 'confirm']) {
		await fireEvent.input(screen.getByTestId(`profile-${field}-password-input`), {
			target: { value: 'FirstPassword1!' }
		});
	}
	await fireEvent.click(screen.getByTestId('profile-update-password-btn'));
	await waitFor(() => expect(profile.changePassword).toHaveBeenCalledWith('', 'FirstPassword1!'));
});

// A guest or a single sign-on account has no password by design.
it('offers no first password to guests and single sign-on accounts', async () => {
	const guest = buildSelfMe();
	guest.full.has_password = false;
	guest.full.user.is_external = true;
	session.me = guest;
	session.user = guest.full.user;
	const view = render(ProfilePage);
	expect(screen.queryByTestId('profile-password-form')).toBeNull();
	view.unmount();

	const sso = buildSelfMe();
	sso.full.has_password = false;
	Object.assign(sso.full, { federation_kind: 'oidc' });
	session.me = sso;
	session.user = sso.full.user;
	render(ProfilePage);
	expect(screen.queryByTestId('profile-password-form')).toBeNull();
});
