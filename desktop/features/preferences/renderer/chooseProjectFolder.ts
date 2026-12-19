import {client} from './client';
export function chooseProjectFolder() {
  return client().preferencesChooseProject();
}
