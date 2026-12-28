import adapter from '@sveltejs/adapter-static';
import { vitePreprocess } from '@sveltejs/vite-plugin-svelte';

/** @type {import('@sveltejs/kit').Config} */
const config = {
	// Consult https://svelte.dev/docs/kit/integrations
	// for more information about preprocessors
	preprocess: [vitePreprocess()],
	onwarn: (warning, handler) => {
		if (warning.code.startsWith('a11y-')) {
			return;
		}
		handler(warning);
	},
	kit: {
		adapter: adapter({ fallback: 'index.html', precompress: true }),
		// The session is kept in the browser: no script of somebody else may read it
		csp: { mode: 'hash', directives: { 'script-src': ['self'] } }
	},
	compilerOptions: {
		warningFilter: (warning) =>
			!warning.code.startsWith('a11y') && warning.code !== 'state_referenced_locally'
	}
};

export default config;
