export type SortState = { key: string; dir: 1 | -1 } | null;
export type SortValue = string | number | null;

export function toggleSort(sort: SortState, key: string): SortState {
  return { key, dir: sort?.key === key && sort.dir === 1 ? -1 : 1 };
}

export function sortRows<T>(rows: T[], sort: SortState, value: (row: T, key: string) => SortValue): T[] {
  if (!sort) return rows;
  return [...rows].sort((a, b) => {
    const left = value(a, sort.key);
    const right = value(b, sort.key);
    if (left === null) return right === null ? 0 : 1;
    if (right === null) return -1;
    const order = typeof left === 'number' && typeof right === 'number'
      ? left - right
      : String(left).localeCompare(String(right), 'zh', { numeric: true });
    return order * sort.dir;
  });
}
