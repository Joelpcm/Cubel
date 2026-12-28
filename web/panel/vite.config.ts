import tailwindcss from '@tailwindcss/vite';
import { sveltekit } from '@sveltejs/kit/vite';
import { defineConfig } from 'vite';
import { readFileSync } from 'fs';

// The version is the one of the program, that carries this web inside
function getVersion() {
	const found = readFileSync('../../Cargo.toml', 'utf8').match(/^version = "(.+)"/m);
	return found ? `v${found[1]}` : 'dev';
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
