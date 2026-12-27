import { describe, it, expect } from 'vitest';
import { dayOf, endDayProblem, endOfDayIso, lastCheckProblem, partnerState } from './partnerFormat';

describe('an end date picked in a date field', () => {
	// "Ends on 31 March" has to still work during 31 March. Sending the
	// start of the day (as the share-expiry helper does) would end the
	// approval before that day's work began. The time is the last moment of
	// the day where the administrator is.
	it('is sent as the last moment of that day, in local time', () => {
		const iso = endOfDayIso('2027-03-31');
		expect(iso).toBe(new Date(2027, 2, 31, 23, 59, 59, 999).toISOString());
	});

	// The edit dialog fills its date field from the stored time and compares
	// the field against it to tell "untouched" from "changed". If the two
	// directions disagreed by a day, every edit of the name would silently
	// move the end date.
	it('reads back as the day that was picked', () => {
		for (const day of ['2027-03-31', '2027-01-01', '2027-12-31', '2028-02-29']) {
			expect(dayOf(endOfDayIso(day))).toBe(day);
		}
	});

	// An empty field means "no end date" and must not become a date. A day
	// that does not exist would otherwise roll into the next month.
	it('is nothing for an empty, unreadable or impossible day', () => {
		expect(endOfDayIso('')).toBeNull();
		expect(endOfDayIso('31/03/2027')).toBeNull();
		expect(endOfDayIso('2027-02-31')).toBeNull();
		expect(dayOf(null)).toBe('');
		expect(dayOf(undefined)).toBe('');
		expect(dayOf('not a date')).toBe('');
	});

	// Pin: "nothing" from `endOfDayIso` is sent as "no end date". A date
	// field takes a year with a digit too many (`20271-03-31`), which is
	// not read; saved as it stood, the approval the administrator meant to
	// end would never end, and nothing would say so. An empty field is the
	// one way to ask for no end date, so only that passes without a date.
	it('is refused, not dropped, when the field holds something that is not a day', () => {
		expect(endDayProblem('')).toBeNull();
		expect(endDayProblem('   ')).toBeNull();
		expect(endDayProblem('2027-03-31')).toBeNull();
		for (const unreadable of ['20271-03-31', '2027-02-31', '31/03/2027']) {
			expect(endOfDayIso(unreadable), unreadable).toBeNull();
			expect(endDayProblem(unreadable), unreadable).toContain('cannot be used');
		}
	});
});

describe('how a partner stands', () => {
	// "Ended" is not a status the server sends: it is an active partner the
	// server no longer calls usable because its end date passed. Reading
	// `status` alone would show such a partner as Active while nothing can
	// be shared with it.
	it('is ended when active but no longer usable', () => {
		expect(partnerState({ status: 'active', usable: true })).toBe('active');
		expect(partnerState({ status: 'active', usable: false })).toBe('ended');
	});

	// A suspended partner is never usable either. It must read as Suspended
	// (resume it), not as Ended (change its end date).
	it('is suspended whenever the administrator suspended it', () => {
		expect(partnerState({ status: 'suspended', usable: false })).toBe('suspended');
	});
});

describe('the last check', () => {
	it('has nothing to say when it went well', () => {
		expect(lastCheckProblem(null)).toBeNull();
		expect(lastCheckProblem(undefined)).toBeNull();
	});

	it('says in words what the server reported', () => {
		expect(lastCheckProblem('unreachable')).toBe('Did not answer the last check');
		expect(lastCheckProblem('not_ocm')).toBe('Does not offer sharing between organizations');
		expect(lastCheckProblem('old_protocol')).toBe(
			'Uses an older version of the sharing protocol that is not supported'
		);
	});

	// Pin: a partner whose server stopped offering invitations is recorded as
	// `no_invites`, which this screen had no words for: the row read "The
	// last check failed", as if checking again could help, while the server
	// says in a sentence why such a partner cannot be used.
	it('says that a partner does not offer invitations', () => {
		expect(lastCheckProblem('no_invites')).toBe(
			'Does not offer invitations between organizations, which OxiNimbus needs'
		);
	});

	// A reason this screen does not know yet (a newer server) is still a
	// failed check. Showing nothing would make a broken partner look fine,
	// and showing the raw code would put the server's vocabulary on screen.
	it('still warns about a reason it does not know', () => {
		const text = lastCheckProblem('certificate_expired');
		expect(text).toBe('The last check failed');
	});
});
