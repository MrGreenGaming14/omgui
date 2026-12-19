import {type ProjectSummary, summaryFields, type ProjectOverview, overviewFields} from './api';
import {project} from '../../../app/shared/validation';

export function parseProjectSummaries(json: string): ProjectSummary[] {
  const rows: unknown = JSON.parse(json);
  if (!Array.isArray(rows)) throw new TypeError('Expected a project summary array');
  return rows.map((row, index) => project(summaryFields, row, `project summary at index ${index}`));
}

export function parseProjectOverview(json: string): ProjectOverview {
  return project(overviewFields, JSON.parse(json), 'project overview');
}
