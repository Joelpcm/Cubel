// Browsers only offer navigator.clipboard with HTTPS or in the same machine:
// a panel in the local network needs the old way.
export async function copyToClipboard(text: string): Promise<boolean> {
	try {
		if (navigator.clipboard?.writeText) {
			await navigator.clipboard.writeText(text);
			return true;
		}
	} catch {
		// Not allowed: the old way may be.
	}
	return copyTheOldWay(text);
}

function copyTheOldWay(text: string): boolean {
	const before = document.activeElement as HTMLElement | null;
	const area = document.createElement('textarea');
	area.value = text;
	area.readOnly = true;
	area.style.position = 'fixed';
	area.style.opacity = '0';
	// Inside the open dialog, which does not let the focus out.
	const place = before?.closest('[role="dialog"], [role="alertdialog"]') ?? document.body;
	place.appendChild(area);
	try {
		area.focus({ preventScroll: true });
		area.select();
		return document.execCommand('copy');
	} catch {
		return false;
	} finally {
		area.remove();
		before?.focus({ preventScroll: true });
	}
}
