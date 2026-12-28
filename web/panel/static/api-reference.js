const dark = new URLSearchParams(location.search).get('theme') !== 'light';
document.body.className = dark ? 'dark-mode' : 'light-mode';
window.Scalar.createApiReference('#api-reference', {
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
