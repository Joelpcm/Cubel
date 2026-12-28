import tailwindcss from '@tailwindcss/vite';
import { sveltekit } from '@sveltejs/kit/vite';
import { defineConfig } from 'vite';
import { execSync } from 'child_process';

// The version comes from the build, or from git when working on it
function getVersion() {
	if (process.env.APP_VERSION) return process.env.APP_VERSION;
	try {
		return execSync('git describe --tags --always').toString().trim() || 'dev';
	} catch {
		return 'dev';
	}
}

export default defineConfig({
	plugins: [tailwindcss(), sveltekit()],
	define: {
		__APP_VERSION__: JSON.stringify(getVersion())
	},
	server: {
		proxy: {
			'/api': {
				target: 'http://localhost:8080',
				changeOrigin: true
			},
			// Calls to the backend
			'/cubel.v1': {
				target: 'http://localhost:8080',
				changeOrigin: true
			},
			// Keeps browser Host so backend origin check passes
			'/ws': {
				target: 'ws://localhost:8080',
				ws: true
			}
		}
	},
	optimizeDeps: {
		include: ['monaco-editor']
	},
	build: {
		rollupOptions: {
			onwarn(warning, warn) {
				if (warning.code === 'UNUSED_EXTERNAL_IMPORT') {
					return;
				}
				warn(warning);
			}
		}
	}
});
