import { useEffect } from 'react';
import { useQueryClient } from '@tanstack/react-query';
import { queryKeys } from './queries';

/**
 * The server pushes a topic string ("wallet" or "chain") over SSE. Rather than
 * refetching everything on every event, each topic invalidates only the queries
 * it affects; React Query then refetches just what is actually mounted.
 */
const TOPICS = new Map<string, readonly string[]>([
  ['wallet', [...queryKeys.accounts, 'activity', 'send-quote', 'wallet-transaction']],
  [
    'chain',
    [
      ...queryKeys.status,
      'blocks',
      ...queryKeys.mempool,
      'block',
      'transaction',
      'wallet-transaction',
      'address',
    ],
  ],
  ['sync', queryKeys.status],
  ['mining', queryKeys.mining],
]);
const RESYNC_FAMILIES = new Set([...TOPICS.values()].flat());

export function useServerEvents(): void {
  const queryClient = useQueryClient();

  useEffect(() => {
    const source = new EventSource('/api/v1/events');

    // Discard pre-subscription reads; the stream does not replay missed updates.
    source.onopen = () => {
      void queryClient.cancelQueries().then(() => queryClient.invalidateQueries());
    };

    const onUpdate = (event: MessageEvent<string>) => {
      const families = TOPICS.get(event.data) ?? RESYNC_FAMILIES;
      for (const family of families) {
        void queryClient.invalidateQueries({ queryKey: [family] });
      }
    };

    source.addEventListener('update', onUpdate as EventListener);
    return () => {
      source.removeEventListener('update', onUpdate as EventListener);
      source.close();
    };
  }, [queryClient]);
}
