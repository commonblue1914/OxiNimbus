<script lang="ts">
	// Test double for `PartnerOrganizationsCard`, for the admin page's test.
	//
	// The real card hides itself when partner sharing is off, so mounting it
	// could not show whether the PAGE left it out: the page's own gate could
	// be deleted and "absent" would still pass. This one always draws its
	// mark and asks the server nothing, so its presence is the page's
	// decision alone. The card itself is pinned in
	// `../PartnerOrganizationsCard.test.ts`.
</script>

<div data-testid="partner-organizations-card-stub"></div>
