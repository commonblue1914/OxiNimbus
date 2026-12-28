/**
 * How opening or making a vault key set can fail.
 *
 * Its own file so the page can name these without loading the key code,
 * which stays in the worker's bundle.
 */
export type VaultErrorCode =
	/** The passphrase or recovery phrase does not open this key set. */
	| 'wrong_secret'
	/** Not 24 words of the list, or the check word does not fit. */
	| 'invalid_phrase'
	/** The stored key set does not hold together: altered, mixed up or cut. */
	| 'tampered'
	/** A format or stretching this app does not know. */
	| 'unsupported'
	/** No wrap for the chosen way of unlocking. */
	| 'no_such_wrap'
	| 'weak_passphrase'
	/** A name that is empty, too long, or holds a slash or a control character. */
	| 'invalid_name'
	/** This browser lacks Ed25519 or X25519 in WebCrypto, or cannot start a worker. */
	| 'browser_unsupported'
	/** A fault that is none of the above: the worker died, or a bug. */
	| 'failed';

export class VaultError extends Error {
	constructor(
		readonly code: VaultErrorCode,
		message?: string
	) {
		super(message ?? code);
		this.name = 'VaultError';
	}
}
