import {localImagePath} from './api';
import {supportsDrivePaths} from './platform';

export function nativeImagePath(destination: string) {
  return localImagePath(destination, supportsDrivePaths());
}
