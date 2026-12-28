import { describe, it, expect } from 'vitest';
import { VaultSession, type VaultAnswer, type VaultResult } from './vaultSession';
import type { StoredVaultKeys } from './vaultCrypto';

const ALICE = '6f1d1a52-8d1c-4d0e-9c69-0d6f6a1d2e11';
const PASSPHRASE = 'correct horse battery staple';

function result<Op extends VaultResult['op']>(
	answer: VaultAnswer,
	op: Op
): Extract<VaultResult, { op: Op }> {
	if (!answer.ok) throw new Error(`refused: ${answer.code}`);
	expect(answer.result.op).toBe(op);
	return answer.result as Extract<VaultResult, { op: Op }>;
}

/** What the server would hand back for a key set it stored. */
function stored(request: {
	format: number;
	kem_public: string;
	sig_public: string;
	key_proof: string;
	wrapped_private: string;
	wraps:
		| StoredVaultKeys['wraps']
		| Record<string, Omit<StoredVaultKeys['wraps'][number], 'method'>>;
}): StoredVaultKeys {
	const wraps = Array.isArray(request.wraps)
		? request.wraps
		: Object.entries(request.wraps).map(([method, w]) => ({ method, ...w }));
	return { ...request, wraps };
}

async function made(session: VaultSession) {
	return result(
		await session.handle({ op: 'create', userId: ALICE, passphrase: PASSPHRASE }),
		'create'
	);
}

describe('the vault worker', () => {
	// Until the server has the key set, nothing may behave as if there were
	// one: a wrap made now would be for a key no stored set holds.
	it('does not open a key set the server has not stored', async () => {
		const session = new VaultSession();
		await made(session);
		expect(result(await session.handle({ op: 'state' }), 'state').unlocked).toBe(false);
		expect(await session.handle({ op: 'recoveryWrap' })).toEqual({ ok: false, code: 'locked' });

		await session.handle({ op: 'discard' });
		expect(await session.handle({ op: 'adopt' })).toEqual({ ok: false, code: 'locked' });
	});

	it('opens it once adopted, and closes on lock', async () => {
		const session = new VaultSession();
		await made(session);
		result(await session.handle({ op: 'adopt' }), 'adopt');
		expect(result(await session.handle({ op: 'state' }), 'state')).toMatchObject({
			unlocked: true,
			userId: ALICE
		});

		result(await session.handle({ op: 'lock' }), 'lock');
		expect(result(await session.handle({ op: 'state' }), 'state').unlocked).toBe(false);
		expect(await session.handle({ op: 'passphraseWrap', passphrase: PASSPHRASE })).toEqual({
			ok: false,
			code: 'locked'
		});
	});

	it('hands out the phrase, the wraps and the verifier, and never the key', async () => {
		const session = new VaultSession();
		const first = await made(session);
		expect(first.recoveryPhrase.split(' ')).toHaveLength(24);
		await session.handle({ op: 'adopt' });

		const wrap = result(
			await session.handle({ op: 'passphraseWrap', passphrase: 'another long passphrase' }),
			'passphraseWrap'
		);
		// The verifier is the one the key set was stored with: the server
		// compares against exactly that.
		expect(wrap.verifier).toBe(first.request.verifier);
		expect(Object.keys(wrap).sort()).toEqual(['op', 'verifier', 'wrap']);

		const recovery = result(await session.handle({ op: 'recoveryWrap' }), 'recoveryWrap');
		expect(recovery.recoveryPhrase).not.toBe(first.recoveryPhrase);
		expect(Object.keys(recovery).sort()).toEqual(['op', 'recoveryPhrase', 'verifier', 'wrap']);
	});

	// The whole promise of the recovery sheet, through the same door the
	// page uses: another browser, the words only, and a new passphrase
	// that then opens the same key set.
	it('recovers in a second session with the phrase and sets a passphrase that works', async () => {
		const first = new VaultSession();
		const created = await made(first);
		const keys = stored(created.request);

		const second = new VaultSession();
		result(
			await second.handle({
				op: 'unlock',
				userId: ALICE,
				keys,
				secret: { recoveryPhrase: created.recoveryPhrase }
			}),
			'unlock'
		);
		const wrap = result(
			await second.handle({ op: 'passphraseWrap', passphrase: 'a brand new passphrase' }),
			'passphraseWrap'
		);
		expect(wrap.verifier).toBe(created.request.verifier);

		const after: StoredVaultKeys = {
			...keys,
			wraps: keys.wraps.map((w) =>
				w.method === 'passphrase' ? { method: 'passphrase', ...wrap.wrap } : w
			)
		};
		const third = new VaultSession();
		result(
			await third.handle({
				op: 'unlock',
				userId: ALICE,
				keys: after,
				secret: { passphrase: 'a brand new passphrase' }
			}),
			'unlock'
		);
		expect(
			await third.handle({
				op: 'unlock',
				userId: ALICE,
				keys: after,
				secret: { passphrase: PASSPHRASE }
			})
		).toEqual({ ok: false, code: 'wrong_secret' });
	});

	// "Change passphrase" checks the current one with the vault open. A
	// wrong guess must not close what was open, or lock the person out of
	// a tab they were working in.
	it('keeps an opened key set open after a wrong passphrase', async () => {
		const session = new VaultSession();
		const created = await made(session);
		await session.handle({ op: 'adopt' });
		expect(
			await session.handle({
				op: 'unlock',
				userId: ALICE,
				keys: stored(created.request),
				secret: { passphrase: 'not the passphrase!' }
			})
		).toEqual({ ok: false, code: 'wrong_secret' });
		expect(result(await session.handle({ op: 'state' }), 'state').unlocked).toBe(true);
	});

	it('refuses a short new passphrase', async () => {
		const session = new VaultSession();
		await made(session);
		await session.handle({ op: 'adopt' });
		expect(await session.handle({ op: 'passphraseWrap', passphrase: 'short' })).toEqual({
			ok: false,
			code: 'weak_passphrase'
		});
	});

	// A fault's text could quote what it was working on.
	it('answers a fault with a code and nothing else', async () => {
		const session = new VaultSession();
		const answer = await session.handle({
			op: 'unlock',
			userId: ALICE,
			keys: null as unknown as StoredVaultKeys,
			secret: { passphrase: PASSPHRASE }
		});
		expect(answer).toEqual({ ok: false, code: 'failed' });
	});
});
