import { z } from 'zod';
import { poolSchema } from '@/lib/api';
import { parseZec, ZATOSHIS_PER_ZEC } from '@/lib/money';

/** Server-side faucet ceiling (`api.rs`: `5 * ZATOSHIS_PER_ZEC`). */
export const FAUCET_MAX_ZATOSHI = 5n * ZATOSHIS_PER_ZEC;

/** Consensus supply ceiling (`zcash_protocol::value::MAX_MONEY`). */
export const MAX_MONEY_ZATOSHI = 21_000_000n * ZATOSHIS_PER_ZEC;

/** Server-side mining bounds (`api.rs`: `(1..=10_000)`). */
export const MINE_MIN_BLOCKS = 1;
export const MINE_MAX_BLOCKS = 10_000;

/** Selects and inputs hand back strings; the schema owns the conversion. */
const accountIdField = z
  .string()
  .regex(/^[1-5]$/, 'Choose a development account.')
  .transform(Number);

/**
 * Amounts stay as strings through the form so the user's keystrokes are never
 * reinterpreted, and are converted to bigint zatoshi exactly once, here.
 */
const amountField = z
  .string()
  .min(1, 'Enter an amount.')
  .transform((value, ctx) => {
    const zatoshi = parseZec(value);
    if (zatoshi === null) {
      ctx.addIssue({ code: 'custom', message: 'Enter a number with up to 8 decimal places.' });
      return z.NEVER;
    }
    if (zatoshi <= 0n) {
      ctx.addIssue({ code: 'custom', message: 'Amount must be greater than zero.' });
      return z.NEVER;
    }
    if (zatoshi > MAX_MONEY_ZATOSHI) {
      ctx.addIssue({
        code: 'custom',
        message: 'Amount must not exceed 21,000,000 ZEC.',
      });
      return z.NEVER;
    }
    return zatoshi;
  });

/** The destination select's value for "send to `to_address`" rather than an account. */
export const ADDRESS_DESTINATION = 'address';

/** ZIP-302 memo size; the limit is in UTF-8 bytes, not characters. */
export const MEMO_MAX_BYTES = 512;

export const memoByteLength = (memo: string) => new TextEncoder().encode(memo).length;

// A disabled textarea can surface as undefined; treat that as "no memo".
const memoField = z
  .string()
  .default('')
  .refine(
    (memo) => memoByteLength(memo) <= MEMO_MAX_BYTES,
    `Memos are limited to ${MEMO_MAX_BYTES} bytes.`,
  )
  // Memos are zero-padded, so a trailing NUL would be lost on decode.
  .refine((memo) => !memo.endsWith('\0'), 'A memo cannot end with a NUL character.');

export const sendSchema = z
  .object({
    from_account: accountIdField,
    to_account: z.union([accountIdField, z.literal(ADDRESS_DESTINATION)]),
    to_address: z.string().trim().default(''),
    source_pool: poolSchema,
    destination_pool: poolSchema,
    amount: amountField,
    memo: memoField,
  })
  .refine(
    (values) =>
      values.from_account !== values.to_account || values.source_pool !== values.destination_pool,
    {
      message: 'Choose a different account or a different destination pool.',
      path: ['to_account'],
    },
  )
  .refine((values) => values.to_account !== ADDRESS_DESTINATION || values.to_address !== '', {
    message: 'Enter a Regtest address.',
    path: ['to_address'],
  })
  .refine((values) => values.memo === '' || values.destination_pool === 'ironwood', {
    message: 'Transparent outputs cannot carry a memo. Choose the ironwood pool.',
    path: ['memo'],
  })
  .refine((values) => values.memo === '' || values.source_pool !== 'pq_transparent', {
    message: 'Payments from post-quantum coins cannot carry a memo.',
    path: ['memo'],
  })
  .refine(
    (values) =>
      values.source_pool !== 'transparent' || values.destination_pool !== 'pq_transparent',
    {
      message: 'Transparent coins cannot pay this pool. Send them to Ironwood first.',
      path: ['source_pool'],
    },
  );
export type SendInput = z.input<typeof sendSchema>;
export type SendValues = z.output<typeof sendSchema>;

const optionalAmountField = z
  .string()
  .transform((value) => (value.trim() === '' ? undefined : value))
  .pipe(amountField.optional());

export const requestSchema = z.object({
  account_id: accountIdField,
  amount: optionalAmountField,
  memo: memoField,
});
export type RequestInput = z.input<typeof requestSchema>;
export type RequestValues = z.output<typeof requestSchema>;

export const faucetSchema = z
  .object({
    account_id: z.union([accountIdField, z.literal(ADDRESS_DESTINATION)]),
    to_address: z.string().trim().default(''),
    pool: poolSchema,
    amount: amountField.refine(
      (zatoshi) => zatoshi <= FAUCET_MAX_ZATOSHI,
      'The faucet is limited to 5 ZEC per request.',
    ),
  })
  .refine((values) => values.account_id !== ADDRESS_DESTINATION || values.to_address !== '', {
    message: 'Enter a Regtest address.',
    path: ['to_address'],
  });
export type FaucetInput = z.input<typeof faucetSchema>;
export type FaucetValues = z.output<typeof faucetSchema>;

export const mineSchema = z.object({
  blocks: z
    .string()
    .min(1, 'Enter a number of blocks.')
    .transform((value, ctx) => {
      // Number() accepts exponent, hex, binary, and octal forms (1e4, 0x10, 0b11, 0o10).
      if (!/^\d+$/.test(value)) {
        ctx.addIssue({ code: 'custom', message: 'Enter a whole number of blocks.' });
        return z.NEVER;
      }
      const blocks = Number(value.replace(/^0+/, '') || '0');
      if (blocks < MINE_MIN_BLOCKS || blocks > MINE_MAX_BLOCKS) {
        ctx.addIssue({
          code: 'custom',
          message: `Enter between ${MINE_MIN_BLOCKS} and ${MINE_MAX_BLOCKS.toLocaleString()} blocks.`,
        });
        return z.NEVER;
      }
      return blocks;
    }),
});
export type MineInput = z.input<typeof mineSchema>;
export type MineValues = z.output<typeof mineSchema>;
