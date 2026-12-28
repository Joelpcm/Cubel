// Browsable root definitions for the path picker

// Browsable root config and emitted path prefix
export interface PickerRoot {
	id: string;
	label: string;
	context: string;
	backend: 'server' | 'host';
	serverId?: string;
	resolvedPath?: string;
	emitBase?: string;
}

// Static roots or lazy loader called on open
export type RootsInput = PickerRoot[] | (() => Promise<PickerRoot[]>);

// Server data root emitting relative paths
export function serverDataRoot(
	serverId: string,
	opts: { emitBase?: string; context?: string } = {}
): PickerRoot {
	return {
		id: 'server-data',
		label: 'Server data',
		context: opts.context ?? 'relative to the server directory',
		backend: 'server',
		serverId,
		emitBase: opts.emitBase
	};
}

// Folders that a container can use
export async function volumeSourceRoots(opts: { serverId?: string }): Promise<PickerRoot[]> {
	const roots: PickerRoot[] = [];
	if (opts.serverId) {
		roots.push(
			serverDataRoot(opts.serverId, {
				emitBase: '{{server.data_path}}',
				context: '{{server.data_path}}'
			})
		);
	}
	roots.push({
		id: 'host',
		label: 'This machine',
		context: 'whole path, only for administrators',
		backend: 'host',
		resolvedPath: '/'
	});
	return roots;
}
