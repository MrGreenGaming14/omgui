import {
  type ManagedUpdateProduct, type UpdateChannel, type UpdateGateReport, type UpdateProduct, updateProductNames,
  type UpdatesOverview,
} from './api';

export function isManagedUpdateProduct(value: unknown): value is ManagedUpdateProduct {
  return value === 'app' || value === 'omp' || value === 'claude' || value === 'codex' || value === 'agy';
}

export function isUpdateChannel(value: unknown): value is UpdateChannel {
  return value === 'stable' || value === 'nightly';
}

function record(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === 'object' && !Array.isArray(value);
}
function optionalText(value: unknown): value is string | null {
  return value === null || typeof value === 'string';
}
function textList(value: unknown): value is string[] {
  return Array.isArray(value) && value.every(item => typeof item === 'string');
}
function natural(value: unknown): value is number {
  return typeof value === 'number' && Number.isSafeInteger(value) && value >= 0;
}
function gateReport(value: unknown): value is UpdateGateReport | null {
  return value === null || (record(value) && typeof value.from === 'string' && typeof value.to === 'string' &&
    Array.isArray(value.checks) && value.checks.every(check => record(check) && typeof check.label === 'string' &&
      (check.verdict === 'pass' || check.verdict === 'harmful' || check.verdict === 'unrun') && textList(check.details)));
}
function product(value: unknown): value is UpdateProduct {
  return record(value) && typeof value.id === 'string' && Object.hasOwn(updateProductNames, value.id) &&
    typeof value.label === 'string' && typeof value.source === 'string' && typeof value.installed === 'string' &&
    typeof value.changelog === 'string' && optionalText(value.current) && optionalText(value.offered) &&
    optionalText(value.newest) && optionalText(value.held) && optionalText(value.blocked) && optionalText(value.error) &&
    (value.lastCheckUnix === null || natural(value.lastCheckUnix)) && textList(value.staged) && gateReport(value.gateReport) &&
    (value.action === null || (value.blocked === null && isManagedUpdateProduct(value.id) && typeof value.offered === 'string' &&
      (value.action === 'download' || value.action === 'install')));
}
export function parseUpdatesOverview(json: string): UpdatesOverview {
  const value: unknown = JSON.parse(json);
  if (!record(value) || !Array.isArray(value.products) || !value.products.every(product) ||
      !optionalText(value.previousAppVersion) || !optionalText(value.restoredAppVersion) ||
      !isUpdateChannel(value.channel) || !natural(value.checkIntervalSecs) || value.checkIntervalSecs < 1 ||
      (value.githubRequestsLeft !== null && !natural(value.githubRequestsLeft)) || !textList(value.warnings)) {
    throw new TypeError('Invalid native update overview');
  }
  return {
    products: value.products,
    previousAppVersion: value.previousAppVersion,
    restoredAppVersion: value.restoredAppVersion,
    channel: value.channel,
    checkIntervalSecs: value.checkIntervalSecs,
    githubRequestsLeft: value.githubRequestsLeft,
    warnings: value.warnings,
  };
}

export function updateCount(products: readonly UpdateProduct[]): number {
  return products.filter(product => product.current !== null && (product.offered !== null || product.held !== null)).length;
}
