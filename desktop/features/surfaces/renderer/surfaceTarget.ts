import {isRasterLink} from '../../images/shared/api';
import {resolveSurfaceTarget} from '../shared/surfaceTarget';

const options = {isRasterLink};

export function surfaceTarget(href: string) {
  return resolveSurfaceTarget(href, options);
}
