type Limit = number | Partial<Record<NodeJS.Platform | 'default', number>>;
type Budget<T> = {lt: T} | {lte: T};

export interface Metric {
  name: string;
  value: number;
  unit: string;
  budget?: Budget<number>;
}

export function metric(name: string, value: number, options: {unit: string; budget?: Budget<Limit>}): void;
export function reporter(directory: string, file: string): typeof metric;
type Measured = {metrics?: Metric[]; status: string; message?: string};
export function validMetric(entry: unknown): entry is Metric;
export function measurements(directory: string, file: string, result: Measured): void;
export function evaluateBudgets(result: Measured): void;
