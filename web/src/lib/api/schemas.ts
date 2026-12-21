import { z } from 'zod';

/**
 * Runtime contracts for the ths-server API. These are validated rather than
 * merely declared: if the Rust structs change shape, the UI fails loudly at
 * the boundary instead of rendering `undefined` somewhere deep in a tree.
 *
 * Zatoshi fields arrive as JSON numbers. Total supply (2.1e15 zatoshi) sits
 * well inside Number.MAX_SAFE_INTEGER, so the wire value is exact; it is
 * converted to bigint immediately so no arithmetic ever touches a float.
 */

const zatoshi = z
  .number()
  .int()
  .nonnegative()
  .transform((value) => BigInt(value));

const signedZatoshi = z
  .number()
  .int()
  .transform((value) => BigInt(value));

/** `pq_transparent` holds NU8 post-quantum transparent coins, locked to a Bonsai key. */
export const poolSchema = z.enum(['transparent', 'ironwood', 'pq_transparent']);
export type Pool = z.infer<typeof poolSchema>;

export const accountSchema = z.object({
  id: z.number().int().positive(),
  name: z.string(),
  unified_address: z.string(),
  transparent_address: z.string(),
  unified_full_viewing_key: z.string().optional(),
  transparent_zatoshi: zatoshi,
  ironwood_zatoshi: zatoshi,
  /**
   * The NU8 post-quantum transparent (Bonsai) `tu` address. Null until NU8 is
   * active and the wallet has discovered the account's key; absent on servers
   * without NU8 support.
   */
  pq_transparent_address: z.string().nullable().default(null),
  pq_transparent_zatoshi: zatoshi.default(0n),
});
export type Account = z.infer<typeof accountSchema>;

export const paymentRequestSchema = z.object({ uri: z.string().startsWith('zcash:') });
export type PaymentRequest = z.infer<typeof paymentRequestSchema>;

export const activitySchema = z.object({
  id: z.string(),
  kind: z.enum(['send', 'faucet', 'transaction']),
  direction: z.enum(['incoming', 'outgoing', 'internal', 'self', 'unknown']).optional(),
  from_account: z.number().int().nullable().default(null),
  /** Null when the recipient is an address outside the development accounts. */
  to_account: z.number().int().nullable().default(null),
  from_accounts: z.array(z.number().int().min(1).max(5)).optional(),
  to_accounts: z.array(z.number().int().min(1).max(5)).optional(),
  to_address: z.string().nullable().default(null),
  recipient_addresses: z.array(z.string()).optional(),
  /** Recipients outside the development accounts; `recipient_addresses` may also list accounts. */
  external_addresses: z.array(z.string()).optional(),
  source_pool: poolSchema.nullable(),
  destination_pool: poolSchema.nullable(),
  source_pools: z.array(poolSchema).optional(),
  destination_pools: z.array(poolSchema).optional(),
  amount_zatoshi: zatoshi,
  received_zatoshi: zatoshi.nullable().optional(),
  spent_zatoshi: zatoshi.nullable().optional(),
  net_zatoshi: signedZatoshi.nullable().optional(),
  txid: z.string(),
  block_hash: z.string().nullable().default(null),
  mined_height: z.number().int().nonnegative().nullable().optional(),
  status: z.string(),
  last_error: z.string().nullable().default(null),
  created_at: z.string().nullable(),
});
export type Activity = z.infer<typeof activitySchema>;

const developmentAccount = z.number().int().min(1).max(5);

/** A memo as the wallet stored it: UTF-8 text, or any other memo's bytes as hex. */
export const storedMemoSchema = z.union([
  z.strictObject({ text: z.string() }),
  z.strictObject({ hex: z.string().regex(/^[0-9a-f]*$/) }),
]);
export type StoredMemo = z.infer<typeof storedMemoSchema>;

/** One output a development account sent or received, as the local wallet recorded it. */
export const walletOutputSchema = z.object({
  pool: z.enum(['transparent', 'sapling', 'orchard', 'ironwood']),
  index: z.number().int().nonnegative(),
  value_zatoshi: zatoshi,
  /** `faucet` for an output the treasury paid; null for an address outside accounts 1-5. */
  from: z.union([developmentAccount, z.literal('faucet')]).nullable(),
  to: developmentAccount.nullable(),
  to_address: z.string().nullable(),
  change: z.boolean(),
  memo: storedMemoSchema.nullable(),
});
export type WalletOutput = z.infer<typeof walletOutputSchema>;

export const walletTransactionSchema = z.object({
  txid: z.string(),
  status: z.enum(['pending', 'confirmed']),
  mined_height: z.number().int().nonnegative().nullable(),
  confirmations: z.number().int().nonnegative(),
  fee_zatoshi: zatoshi.nullable(),
  /** Whether memos and change flags are final. */
  details: z.enum(['pending', 'complete', 'unavailable']),
  outputs: z.array(walletOutputSchema),
  spends: z.array(
    z.object({
      account: developmentAccount,
      pool: z.enum(['transparent', 'sapling', 'orchard', 'ironwood']),
      value_zatoshi: zatoshi,
    }),
  ),
});
export type WalletTransaction = z.infer<typeof walletTransactionSchema>;

export const addressFaucetSchema = z.object({
  address: z.string(),
  /** `unknown` for a payment saved before a Sapling-only address was rejected. */
  destination_pool: z.union([poolSchema, z.literal('unknown')]),
  amount_zatoshi: zatoshi,
  txid: z.string(),
  block_hash: z.string().nullable(),
  status: z.string(),
  last_error: z.string().nullable(),
});
export type AddressFaucet = z.infer<typeof addressFaucetSchema>;

/** A single-payment ZIP-321 URI as resolved by the server. */
export const paymentUriSchema = z.object({
  address: z.string(),
  destination_pool: poolSchema,
  to_account: z.number().int().nullable(),
  amount_zatoshi: zatoshi.nullable(),
  memo: z.string().nullable(),
});
export type PaymentUri = z.infer<typeof paymentUriSchema>;

/** A Regtest address as resolved by the address faucet's own (looser) rule. */
export const faucetAddressParsedSchema = z.object({
  to_account: z.number().int().nullable(),
});
export type FaucetAddressParsed = z.infer<typeof faucetAddressParsedSchema>;

export const chainInfoSchema = z.object({
  chain: z.string(),
  blocks: z.number().int().nonnegative(),
  bestblockhash: z.string().default(''),
  verificationprogress: z.number().default(0),
});
export type ChainInfo = z.infer<typeof chainInfoSchema>;

/** The ports this instance publishes, so you can point your own code at them. */
export const endpointsSchema = z.object({
  dashboard: z.string(),
  zakura_rpc: z.string(),
  lightwalletd: z.string(),
  p2p: z.string(),
});
export type Endpoints = z.infer<typeof endpointsSchema>;

export const walletSyncSchema = z.object({
  state: z.enum(['ready', 'syncing', 'error']),
  fully_scanned_height: z.number().int().nonnegative().nullable(),
  observed_height: z.number().int().nonnegative().nullable(),
  last_success_at: z.number().int().nonnegative().nullable(),
  error: z.string().nullable(),
});
export type WalletSync = z.infer<typeof walletSyncSchema>;

export const miningModeSchema = z.enum(['auto', 'interval', 'mempool', 'manual']);
export type MiningMode = z.infer<typeof miningModeSchema>;

export const statusSchema = z.object({
  instance: z.string(),
  node: chainInfoSchema.nullable().default(null),
  account_count: z.number().int().nonnegative(),
  /** `true` only when each payment mines its own confirming block. */
  auto_mine: z.boolean(),
  // Optional so a dashboard built before the server grew these fields still loads.
  mining_mode: miningModeSchema.optional(),
  block_time: z.number().int().positive().nullable().optional(),
  mine_on_mempool: z.boolean().optional(),
  network: z.string(),
  settled: z.boolean().optional(),
  settlement_blocker: z.string().nullable().optional(),
  // Optional so a dashboard built before the server grew this field still loads.
  endpoints: endpointsSchema.optional(),
  // Optional so a newer dashboard remains compatible with an older server.
  wallet_sync: walletSyncSchema.optional(),
  // Optional so a dashboard built before #450 still loads; absent on older servers.
  nu7_activation_height: z.number().int().nonnegative().optional(),
  // Null when the chain never activates NU8; absent on servers without NU8 support.
  nu8_activation_height: z.number().int().nonnegative().nullable().optional(),
});
export type Status = z.infer<typeof statusSchema>;

/** A pool's running total, and how this block changed it. Deltas are signed. */
export const valuePoolSchema = z.looseObject({
  id: z.string(),
  chainValueZat: z.number().int().default(0),
  valueDeltaZat: z.number().int().default(0),
  monitored: z.boolean().default(false),
});
export type ValuePool = z.infer<typeof valuePoolSchema>;

/** Node RPC payloads are passed through; only the fields the UI reads are pinned. */
export const blockSchema = z.looseObject({
  hash: z.string(),
  height: z.number().int(),
  time: z.number().int(),
  size: z.number().int(),
  nTx: z.number().int(),
  confirmations: z.number().int(),
  previousblockhash: z.string().optional(),
  tx: z.array(z.unknown()).default([]),
  difficulty: z.number().optional(),
  merkleroot: z.string().optional(),
  finalsaplingroot: z.string().optional(),
  finalorchardroot: z.string().optional(),
  // Note commitment tree sizes; the node leaves out pools whose tree is empty.
  trees: z
    .looseObject({
      sapling: z.looseObject({ size: z.number() }).optional(),
      orchard: z.looseObject({ size: z.number() }).optional(),
    })
    .optional(),
  // Added by the server from `z_gettreestate`; absent for the genesis block.
  finalironwoodroot: z.string().optional(),
  blockcommitments: z.string().optional(),
  version: z.number().optional(),
  chainSupply: z.looseObject({ chainValueZat: z.number().int().default(0) }).optional(),
  valuePools: z.array(valuePoolSchema).default([]),
});
export type Block = z.infer<typeof blockSchema>;

export const blockPageSchema = z.object({
  blocks: z.array(blockSchema),
  next_before: z.number().int().nullable(),
});
export type BlockPage = z.infer<typeof blockPageSchema>;

export const mempoolSchema = z.object({
  transactions: z.array(z.string().regex(/^[0-9a-f]{64}$/i)),
});
export type Mempool = z.infer<typeof mempoolSchema>;

/** Transparent inputs. A coinbase input has no previous output to reference. */
export const txInputSchema = z.looseObject({
  coinbase: z.string().optional(),
  txid: z.string().optional(),
  vout: z.number().int().optional(),
  prevout_unavailable: z.boolean().optional(),
  /** Copied from the spent output when the explorer can resolve the prevout. */
  valueZat: z.number().int().optional(),
  scriptPubKey: z
    .looseObject({
      addresses: z.array(z.string()).default([]),
      type: z.string().optional(),
    })
    .optional(),
});

export const txOutputSchema = z.looseObject({
  n: z.number().int().nonnegative(),
  valueZat: z.number().int().optional(),
  scriptPubKey: z
    .looseObject({
      addresses: z.array(z.string()).default([]),
      type: z.string().optional(),
    })
    .optional(),
});
export type TxOutput = z.infer<typeof txOutputSchema>;
export type TxInput = z.infer<typeof txInputSchema>;

const txOutputsSchema = z
  .array(txOutputSchema)
  .default([])
  .refine((outputs) => new Set(outputs.map((output) => output.n)).size === outputs.length, {
    message: 'transaction output indices must be unique',
  });

/**
 * A post-quantum transparent input of a v7 transaction (NU8). The explorer
 * copies the spent output's value and address when it can resolve it.
 */
export const pqInputSchema = z.looseObject({
  txid: z.string(),
  vout: z.number().int().nonnegative(),
  valueZat: z.number().int().optional(),
  address: z.string().optional(),
});
export type PqInput = z.infer<typeof pqInputSchema>;

/**
 * A post-quantum transparent output. It has no script, only a commitment to
 * the script that may spend it; `n` continues after the legacy outputs. The
 * explorer adds the `tu` address that a Bonsai commitment encodes.
 */
export const pqOutputSchema = z.looseObject({
  n: z.number().int().nonnegative(),
  valueZat: z.number().int().optional(),
  parameterSet: z.string().optional(),
  commitment: z.string().optional(),
  address: z.string().optional(),
});
export type PqOutput = z.infer<typeof pqOutputSchema>;

export const transactionSchema = z.looseObject({
  txid: z.string(),
  transparent_inputs_complete: z.boolean().optional(),
  height: z.number().int().optional(),
  blockhash: z.string().optional(),
  blocktime: z.number().int().optional(),
  confirmations: z.number().int().optional(),
  size: z.number().int().optional(),
  vin: z.array(txInputSchema).default([]),
  vout: txOutputsSchema,
  vShieldedSpend: z.array(z.unknown()).default([]),
  vShieldedOutput: z.array(z.unknown()).default([]),
  vjoinsplit: z.array(z.unknown()).optional(),
  orchard: z
    .looseObject({
      actions: z.array(z.unknown()).default([]),
      /**
       * Net value moving in or out of the Orchard pool. This is public chain
       * data (ZIP 224). It is only the fee when no other pool or transparent
       * value contributes to the transaction.
       */
      valueBalanceZat: z.number().optional(),
    })
    .optional(),
  /**
   * The Ironwood bundle (NU6.3). Once NU6.3 is active every new shielded
   * output is an Ironwood action, and its value balance is public like
   * Orchard's.
   */
  ironwood: z
    .looseObject({
      actions: z.array(z.unknown()).default([]),
      valueBalanceZat: z.number().optional(),
    })
    .optional(),
  valueBalanceZat: z.number().optional(),
  /** Post-quantum transparent inputs and outputs (NU8), absent when there are none. */
  pqvin: z.array(pqInputSchema).optional(),
  pqvout: z.array(pqOutputSchema).optional(),
  /**
   * A v7 coinbase (NU8) has no transparent inputs; its coinbase bundle marks it
   * instead.
   */
  coinbase: z.looseObject({ blockHeight: z.number().int().optional() }).optional(),
  /**
   * Each v7 bundle's net change to the transparent transaction value pool.
   * Bundle type 5 is the fee bundle (ZIP 2002): its delta is the negated fee.
   */
  valuePoolDeltas: z
    .array(
      z.looseObject({
        bundleType: z.number().int(),
        bundleVariant: z.number().int(),
        valueZat: z.number().int(),
      }),
    )
    .optional(),
  version: z.number().optional(),
  versiongroupid: z.string().optional(),
  expiryheight: z.number().int().optional(),
  locktime: z.number().int().optional(),
});
export type Transaction = z.infer<typeof transactionSchema>;

export const addressSchema = z.object({
  address: z.string(),
  balance: z.looseObject({
    balance: zatoshi.default(0n),
    received: zatoshi.default(0n),
  }),
});
export type AddressInfo = z.infer<typeof addressSchema>;

/**
 * Fee and maximum spendable amount from a server-side dry-run proposal.
 * `pending_zatoshi` is Ironwood mined at the tip, left out of `max_zatoshi`
 * until the chain reaches `anchor_height`.
 */
export const sendQuoteSchema = z.object({
  available_zatoshi: zatoshi,
  fee_zatoshi: zatoshi,
  max_zatoshi: zatoshi,
  pending_zatoshi: zatoshi.default(0n),
  anchor_height: z.number().int().nullable().default(null),
});
export type SendQuote = z.infer<typeof sendQuoteSchema>;
export interface SendQuoteInput {
  from_account: number;
  source_pool: Pool;
  destination_pool: Pool;
}

export const apiErrorSchema = z.object({
  error: z.object({ message: z.string(), status: z.number().int() }),
});

export const miningJobSchema = z
  .object({
    id: z.string().uuid(),
    requested_blocks: z.number().int().min(1).max(10_000),
    completed_blocks: z.number().int().nonnegative(),
    state: z.enum(['mining', 'syncing', 'completed', 'failed']),
    error: z.string().nullable(),
    progress_uncertain: z.boolean(),
  })
  .refine((job) => job.completed_blocks <= job.requested_blocks);
export type MiningJob = z.infer<typeof miningJobSchema>;
export const miningJobResponseSchema = z.object({ job: miningJobSchema.nullable() });
