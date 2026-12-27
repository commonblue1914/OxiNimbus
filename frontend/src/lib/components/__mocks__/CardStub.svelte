<script lang="ts">
	// Test double for a self-loading card that a page test is NOT about.
	//
	// Some admin tabs mount several cards that each fetch their own data. A
	// page test about one of them would otherwise have to stand up every
	// neighbour's endpoints just to get the tab on screen. This draws one
	// mark, so the test can still tell that the tab rendered, and asks the
	// server nothing.
</script>

<div data-testid="card-stub"></div>
