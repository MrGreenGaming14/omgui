// OMGUI prepends this to its explicitly loaded OMP extensions. The file is a
// one-byte decision from the desktop sampler, never an agent credential.
import { readFileSync as readAdmission } from 'node:fs';

function registerLaunchAdmission(pi: ExtensionAPI, brokered: boolean) {
	const marker = process.env.OMGUI_LAUNCH_ADMISSION;
	delete process.env.OMGUI_LAUNCH_ADMISSION;
	if (process.platform !== 'linux' || !marker) return;
	pi.on('tool_call', event => {
		const nativeIndex = !brokered && event.toolName === 'lsp';
		if (!nativeIndex && !['task', 'bash', 'eval', 'debug'].includes(event.toolName)) return;
		if (event.toolName === 'debug' && event.input?.action !== 'launch') return;
		let decision: string;
		try { decision = readAdmission(marker, 'utf8'); } catch { return; }
		if (decision === 'H' || (nativeIndex && decision === 'L')) {
			return { block: true, reason: 'OMGUI: insufficient memory for new work. Check Process Manager and retry after recovery.' };
		}
	});
}
