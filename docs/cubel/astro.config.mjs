// @ts-check
import { defineConfig } from 'astro/config';
import starlight from '@astrojs/starlight';

// https://astro.build/config
export default defineConfig({
	integrations: [
		starlight({
			title: 'Cubel',
			customCss: ['./src/styles/custom.css'],
			favicon: '/favicon.png',
			social: [
				{ icon: 'github', label: 'GitHub', href: 'https://github.com/Joelpcm/Cubel' },
			],
			sidebar: [
				{ label: 'Introduction', slug: 'introduction' },
				{
					label: 'Getting Started',
					items: [
						{ label: 'Installing', slug: 'getting-started/install' },
						{ label: 'Proxmox', slug: 'getting-started/proxmox' },
						{ label: 'Updating from 0.0.x', slug: 'getting-started/from-0-0' },
						{ label: 'Building from Source', slug: 'getting-started/build-from-source' },
					],
				},
				{ label: 'Configuration', slug: 'configuration' },
				{
					label: 'Guides',
					items: [
						{ label: 'Modpacks', slug: 'guides/modpacks' },
						{ label: 'Players', slug: 'guides/players' },
						{ label: 'Moving a Server to Cubel', slug: 'guides/import' },
						{ label: 'Server Backups', slug: 'guides/backups' },
						{ label: 'One Address for All Servers', slug: 'guides/proxy' },
						{ label: 'Bedrock Players', slug: 'guides/bedrock' },
						{
							label: 'OIDC',
							items: [
								{ label: 'Keycloak', slug: 'guides/oidc/keycloak' },
								{ label: 'Authelia', slug: 'guides/oidc/authelia' },
								{ label: 'Google', slug: 'guides/oidc/google' },
								{ label: 'Discord', slug: 'guides/oidc/discord' },
							],
						},
					],
				},
				{ label: 'FAQ', slug: 'faq' },
				{ label: 'Troubleshooting', slug: 'troubleshooting' },
				{ label: 'API Reference', slug: 'api' },
				{ label: 'Contributing', slug: 'contributing' },
			],
		}),
	],
});
