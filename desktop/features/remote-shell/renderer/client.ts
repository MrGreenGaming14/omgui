import {rendererClient} from '../../../ui/client';
import type {RemoteShellApi} from '../shared/api';

export const client = rendererClient<RemoteShellApi>;
