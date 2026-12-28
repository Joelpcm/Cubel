<script lang="ts">
	import { cn } from '$lib/utils';

	let { class: className = '' }: { class?: string } = $props();
</script>

<!-- The same drawing as assets/generate_icon.py -->
<svg viewBox="0 0 512 512" class={cn('shrink-0', className)} aria-hidden="true">
	<polygon
		points="256,27 458,143.6 458,368.6 256,485.3 54,368.6 54,143.6"
		fill="#2b1210"
		stroke="#2b1210"
		stroke-width="34"
		stroke-linejoin="round"
	/>
	<polygon points="256,27 458,143.6 256,260.3 54,143.6" fill="#ffc44d" />
	<polygon points="54,143.6 256,260.3 256,485.3 54,368.6" fill="#f07f3a" />
	<polygon points="256,260.3 458,143.6 458,368.6 256,485.3" fill="#b9442c" />
	<polygon points="82.3,198.2 227.7,282.2 227.7,338.4 82.3,254.5" fill="#2b1210" />
	<polygon points="167.1,258.5 215.6,286.4 215.6,320.2 167.1,292.2" fill="#6ff0b8" />
	<polygon points="82.3,290.5 227.7,374.4 227.7,430.7 82.3,346.7" fill="#2b1210" />
	<polygon points="167.1,350.7 215.6,378.7 215.6,412.4 167.1,384.5" fill="#6ff0b8" />
</svg>
