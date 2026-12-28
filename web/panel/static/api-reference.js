const dark = new URLSearchParams(location.search).get('theme') !== 'light';
document.body.className = dark ? 'dark-mode' : 'light-mode';
// Not named api-reference: Scalar would fill that one by itself, with its own settings
window.Scalar.createApiReference('#reference', {
	url: '/api/v1/openapi.json',
	darkMode: dark,
	forceDarkModeState: dark ? 'dark' : 'light',
	hideClientButton: true,
	showDeveloperTools: 'never',
	showToolbar: 'never',
	// Nothing may be asked to others
	withDefaultFonts: false,
	telemetry: false
});
