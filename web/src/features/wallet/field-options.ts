import type { SelectOption } from '@/components/ui/Select';
import type { Account, Pool } from '@/lib/api';

export const POOL_OPTIONS: ReadonlyArray<SelectOption<Pool>> = [
  { value: 'ironwood', label: 'Ironwood (shielded)' },
  { value: 'transparent', label: 'Transparent (public)' },
  { value: 'pq_transparent', label: 'PQ transparent (Bonsai)' },
];

/** The balance an account holds in `pool`. */
export function poolBalance(account: Account, pool: Pool): bigint {
  switch (pool) {
    case 'ironwood':
      return account.ironwood_zatoshi;
    case 'transparent':
      return account.transparent_zatoshi;
    case 'pq_transparent':
      return account.pq_transparent_zatoshi;
  }
}

export function accountOptions(accounts: Account[]): ReadonlyArray<SelectOption<string>> {
  return accounts.map((account) => ({ value: String(account.id), label: account.name }));
}
