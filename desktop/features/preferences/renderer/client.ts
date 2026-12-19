import {rendererClient} from '../../../ui/client';
import type {PreferencesApi, WindowSettingsApi} from '../shared/api';
import type {HostApi} from '../../../app/shared/api';

export const client = rendererClient<PreferencesApi & WindowSettingsApi & HostApi>;
