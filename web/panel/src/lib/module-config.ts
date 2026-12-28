import type { ModuleConfigField } from '$lib/proto/cubel/v1/storage_pb';
import { ModuleConfigFieldType } from '$lib/proto/cubel/v1/storage_pb';

// What the panel shows instead of a password that is already saved
export const HIDDEN = '••••••••';

// Matches backend envTruthy parsing
function envTruthy(value: string | undefined): boolean {
	const v = (value ?? '').trim().toLowerCase();
	return v !== '' && v !== 'false' && v !== '0';
}

// Validates config fields locally while skipping template aliases
export function evaluateConfigField(
	field: ModuleConfigField,
	values: Record<string, string>
): string | null {
	const val = (values[field.env] ?? '').trim();
	const name = field.label || field.env;
	let required = field.required;
	if (required && field.requiredUnless && envTruthy(values[field.requiredUnless])) {
		required = false;
	}
	if (!val) {
		return required ? `${name} is required` : null;
	}
	if (val.includes('{{') || val === HIDDEN) return null;
	if (field.type === ModuleConfigFieldType.INT) {
		const n = Number(val);
		if (!Number.isInteger(n)) {
			return `${name} must be a number`;
		}
		if (field.min !== undefined && n < field.min) {
			return `${name} must be at least ${field.min}`;
		}
		if (field.max !== undefined && n > field.max) {
			return `${name} must be at most ${field.max}`;
		}
	} else if (field.type === ModuleConfigFieldType.BOOL) {
		if (val !== 'true' && val !== 'false') {
			return `${name} must be true or false`;
		}
	} else if (field.type === ModuleConfigFieldType.SELECT) {
		if (!field.options.some((o) => o.value === val)) {
			return `${name} must be one of the listed options`;
		}
	}
	if (field.regex) {
		try {
			if (!new RegExp(field.regex).test(val)) {
				return field.regexMessage || `${name} does not have the required format`;
			}
		} catch {
			// Invalid regex patterns are rejected on save
		}
	}
	return null;
}

// Groups config fields while preserving declaration order
export function groupedConfigFields(fields: ModuleConfigField[]): [string, ModuleConfigField[]][] {
	const groups: [string, ModuleConfigField[]][] = [];
	for (const field of fields) {
		if (!field.env) continue;
		const name = field.group || '';
		const existing = groups.find(([g]) => g === name);
		if (existing) existing[1].push(field);
		else groups.push([name, [field]]);
	}
	return groups;
}
