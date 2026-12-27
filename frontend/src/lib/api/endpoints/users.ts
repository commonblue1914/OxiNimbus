/**
 * Per-user profile resolution via `GET /api/users/{id}`, cached per id.
 *
 * Used to render external (and any non-directory) users in share/recipient UIs
 * with their real name, email, avatar and an internal/external flag — the
 * system address book only lists internal users, so external grant subjects
 * would otherwise show as a bare UUID. Mirrors the original `systemUsers`
 * resolver. The endpoint enforces its own visibility rules; a non-visible
 * profile resolves to `null` so callers fall back to whatever label they have.
 */
import { apiFetch } from '$lib/api/client';

export interface ResolvedUser {
	id: string;
	name: string;
	email: string;
	image: string | null;
	isExternal: boolean;
	/** Presence — TRUE when the server observed a request on any of this
	 * user's non-revoked sessions within the last 5 min (backend
	 * `PublicUserDto.is_online`). Drives the presence dot overlay on
	 * `<UserAvatar>` / `<UserVignette>`. `false` when the caller's
	 * source didn't compute presence (a bare `resolveUser(id)` from
	 * pre-3-layer callers, an older backend build) — dot stays dark. */
	isOnline: boolean;
	/** Set for a person at a partner organization, for a place that shows
	 *  the person and their organization on lines of their own. `name` above
	 *  holds both in one line, for every other place. */
	partner?: { name: string; host: string };
}

/** Subset of the backend `PublicUserDto` we consume here. */
interface PublicUserShape {
	id: string;
	username?: string | null;
	given_name?: string | null;
	family_name?: string | null;
	email?: string | null;
	image?: string | null;
	is_external: boolean;
	is_online?: boolean;
}

/**
 * What the address of a stand-in account ends in. A person at a partner
 * organization has an account here only so that a share can point at it; its
 * address is made up (`ocm-…@partner.invalid`, see `standin_email` in the
 * server's `partner_service.rs`) and reaches nobody.
 */
const STANDIN_ADDRESS = '@partner.invalid';

/**
 * A profile as the lists show it.
 *
 * A stand-in account has no username, so the rule for everyone else (their
 * username, else their address) named such a person by the made-up address.
 * They are named the way the server names them instead: the name they go by
 * in given name, their organization's address in brackets in family name.
 */
function toResolved(u: PublicUserShape): ResolvedUser {
	const base = {
		id: u.id,
		image: u.image ?? null,
		isExternal: u.is_external,
		isOnline: u.is_online ?? false
	};
	if (u.email?.endsWith(STANDIN_ADDRESS)) {
		const name = u.given_name?.trim() ?? '';
		const host = u.family_name?.trim() ?? '';
		return {
			...base,
			name: [name, host].filter(Boolean).join(' ') || u.id,
			email: '',
			partner: { name, host: host.replace(/^\((.*)\)$/, '$1') }
		};
	}
	return { ...base, name: u.username?.trim() || u.email || u.id, email: u.email ?? '' };
}

// id → in-flight/resolved lookup (the Promise is cached so concurrent callers
// for the same id share one request, and a `null` result isn't re-fetched).
const cache = new Map<string, Promise<ResolvedUser | null>>();

export function resolveUser(id: string): Promise<ResolvedUser | null> {
	const hit = cache.get(id);
	if (hit) return hit;

	const pending = (async (): Promise<ResolvedUser | null> => {
		try {
			const res = await apiFetch(`/api/users/${encodeURIComponent(id)}`, {
				credentials: 'same-origin'
			});
			if (!res.ok) return null;
			return toResolved((await res.json()) as PublicUserShape);
		} catch {
			return null;
		}
	})();

	cache.set(id, pending);
	return pending;
}

/**
 * Prime the resolver cache from data the caller already has in hand.
 * When a list endpoint (e.g. `/api/admin/users`) ships full
 * `PublicUser` rows, the admin page seeds this cache in its load path
 * so every subsequent `resolveUser(id)` call (from `UserVignette`
 * mounted per-row) hits the cache synchronously — no per-row
 * `/api/users/{id}` follow-up fetch. Kills the N+1 that motivated
 * widening `/api/admin/users` to include the avatar (see
 * `docs/plan/userdto-refactor.md` § N+1).
 *
 * No-op when the id is already cached (in-flight or resolved). This
 * makes seeding safe to call unconditionally — never clobbers an
 * authoritative in-flight lookup with a stale seed.
 */
export function seedUser(u: PublicUserShape): void {
	if (cache.has(u.id)) return;
	cache.set(u.id, Promise.resolve(toResolved(u)));
}
