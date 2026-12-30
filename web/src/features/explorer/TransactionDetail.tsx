import { useId, useState } from 'react';
import { Link, useParams } from 'react-router-dom';
import { Copy, EyeOff } from 'lucide-react';
import { DataRow, Panel, PanelNote } from '@/components/ui/Panel';
import { CopyButton } from '@/components/ui/CopyButton';
import { Badge } from '@/components/ui/Badge';
import { DataTable, NumCell, Row, type Column } from '@/components/ui/DataTable';
import { ErrorState, LoadingState } from '@/components/ui/StateBlock';
import { SakuraMark } from '@/components/ui/SakuraMark';
import { useAccounts, useTransaction } from '@/hooks/queries';
import { errorMessage, type Account, type TxInput } from '@/lib/api';
import { AccountLabel } from './AccountLabel';
import { formatZecAmount } from '@/lib/money';
import { chainTime, shortHash } from '@/lib/format';
import { actionSummary, summariseShielding, transactionFee } from './shielding';
import { resolveTransparentInput } from './resolve-input';
import { Stat } from '@/components/ui/Stat';
import { BACK_LINK } from './back-link';
import { DecryptedActions } from './DecryptedActions';
import { Button } from '@/components/ui/Button';

const IO_COLUMNS: Column[] = [
  { key: 'n', header: '#', width: '72px' },
  { key: 'address', header: 'Address' },
  { key: 'value', header: 'Value', align: 'right', width: '160px' },
];

/**
 * A transaction can spend more than one output from the same previous
 * transaction, so the txid alone is not unique across input rows. Coinbase
 * and incomplete inputs fall back to the (fixed) input index instead.
 */
function inputKey(input: TxInput, index: number): string {
  return input.txid !== undefined && input.vout !== undefined
    ? `${input.txid}:${input.vout}`
    : String(index);
}

/**
 * Post-quantum (NU8) inputs and outputs. They are as public as transparent ones,
 * but each is locked to a Bonsai key's script commitment rather than a script.
 */
function PostQuantumRows({
  eyebrow,
  rows,
  accounts,
}: {
  eyebrow: string;
  rows: { key: string; n: number; address?: string; to?: string; valueZat?: number }[];
  accounts: Account[] | undefined;
}) {
  const noun = eyebrow === 'POST-QUANTUM INPUTS' ? 'input' : 'output';
  return (
    <Panel
      eyebrow={eyebrow}
      title={`${rows.length} post-quantum transparent ${noun}${rows.length === 1 ? '' : 's'}`}
    >
      <DataTable columns={IO_COLUMNS}>
        {rows.map((row, index) => (
          <Row key={row.key} index={index} {...(row.to ? { to: row.to } : {})}>
            <td className="text-ink-muted tabular-nums">{row.n}</td>
            <td>
              <span className="text-ink block truncate font-mono" title={row.address}>
                {row.address ?? '—'}
              </span>
              {row.address && <AccountLabel accounts={accounts} address={row.address} />}
            </td>
            <NumCell className="font-semibold">
              {row.valueZat === undefined ? '—' : formatZecAmount(BigInt(row.valueZat))}
            </NumCell>
          </Row>
        ))}
      </DataTable>
    </Panel>
  );
}

function PublicInputs({ vin, accounts }: { vin: TxInput[]; accounts: Account[] | undefined }) {
  // The server attempts to resolve every prevout before it hands the transaction
  // over, so refetching previous transactions here would repeat that work — and
  // each refetch triggers another round of it server-side.
  return (
    <Panel
      eyebrow="PUBLIC INPUTS"
      title={`${vin.length} transparent input${vin.length === 1 ? '' : 's'}`}
    >
      <DataTable columns={IO_COLUMNS}>
        {vin.map((input, index) => {
          const resolved = resolveTransparentInput(input);
          const label = resolved.coinbase
            ? 'Coinbase'
            : (resolved.address ?? (resolved.prevTxid ? shortHash(resolved.prevTxid) : '—'));
          const to = resolved.address
            ? `/explorer/address/${resolved.address}`
            : resolved.prevTxid
              ? `/explorer/tx/${resolved.prevTxid}`
              : undefined;
          return (
            <Row key={inputKey(input, index)} index={index} {...(to ? { to } : {})}>
              <td className="text-ink-muted tabular-nums">{index}</td>
              <td>
                {to ? (
                  <Link to={to} className="text-accent-strong font-mono hover:underline">
                    <span className="block truncate" title={resolved.address ?? resolved.prevTxid}>
                      {label}
                    </span>
                  </Link>
                ) : (
                  <span className="text-ink block truncate font-mono">{label}</span>
                )}
                {resolved.address && (
                  <AccountLabel accounts={accounts} address={resolved.address} />
                )}
                {input.prevout_unavailable && (
                  <span className="text-warning mt-1 block text-[11px]">
                    Previous output details unavailable
                  </span>
                )}
              </td>
              <NumCell className="font-semibold">
                {input.prevout_unavailable
                  ? 'Unavailable'
                  : resolved.valueZat === undefined
                    ? '—'
                    : formatZecAmount(BigInt(resolved.valueZat))}
              </NumCell>
            </Row>
          );
        })}
      </DataTable>
    </Panel>
  );
}

export function TransactionDetail() {
  const { txid = '' } = useParams<{ txid: string }>();
  const transaction = useTransaction(txid);
  const accounts = useAccounts();
  // Keyed by transaction, so opening another transaction starts closed.
  const [decryptedTxid, setDecryptedTxid] = useState<string | null>(null);
  const decryptedId = useId();

  if (transaction.isPending) return <LoadingState label="Loading transaction…" />;
  if (transaction.isError) {
    return (
      <div className="grid gap-4">
        <h1 className="text-2xl font-bold tracking-[-0.02em]">Transaction</h1>
        <ErrorState
          message={errorMessage(transaction.error)}
          action={
            <Link to="/explorer" className={BACK_LINK}>
              Back to blocks
            </Link>
          }
        />
      </div>
    );
  }

  const tx = transaction.data;
  const shielding = summariseShielding(tx);
  const fee = transactionFee(tx);
  const confirmations = tx.confirmations ?? 0;
  const transparentInputsComplete = tx.transparent_inputs_complete !== false;
  const decrypting = decryptedTxid === tx.txid;
  const pqInputs = tx.pqvin ?? [];
  const pqOutputs = tx.pqvout ?? [];

  return (
    <div className="grid gap-4">
      <header className="flex flex-wrap items-center justify-between gap-3">
        <div className="flex items-center gap-3">
          <h1 className="text-2xl font-bold tracking-[-0.02em]">Transaction</h1>
          <code className="text-ink-muted font-mono text-[13px]">{shortHash(tx.txid, 12, 8)}</code>
          <CopyButton
            value={tx.txid}
            label="Copy transaction ID"
            icon={<Copy className="size-4" />}
          />
        </div>
        <div className="flex items-center gap-2">
          {shielding.fullyShielded && <Badge tone="accent">Fully shielded</Badge>}
          {shielding.mixed && <Badge tone="warning">Partly transparent</Badge>}
          <Badge tone={confirmations > 0 ? 'positive' : 'warning'}>
            {confirmations.toLocaleString()} conf
          </Badge>
        </div>
      </header>

      <section className="grid gap-3 sm:grid-cols-2 xl:grid-cols-4">
        <Stat
          label="Shielded actions"
          value={String(shielding.shieldedActions)}
          tone={shielding.shieldedActions > 0 ? 'accent' : 'muted'}
        />
        <Stat
          label="Block"
          value={tx.height === undefined ? 'Pending' : `#${tx.height.toLocaleString()}`}
        />
        <Stat label="Size" value={tx.size === undefined ? '—' : `${tx.size.toLocaleString()} B`} />
        <Stat label="Chain time" value={chainTime(tx.blocktime)} />
      </section>

      {/* What the transaction discloses publicly is the headline fact about a
          Zcash transaction, so it leads rather than sitting below the header. */}
      <Panel eyebrow="DISCLOSURE" title="What this transaction reveals">
        {!transparentInputsComplete && (
          <div className="border-warning/30 bg-warning-soft flex items-start gap-3 border-b px-5 py-4">
            <EyeOff className="text-warning mt-0.5 size-5 shrink-0" aria-hidden />
            <div>
              <b className="text-warning block text-[13px]">Some input details are unavailable</b>
              <p className="text-ink-muted mt-1 text-[12px] leading-relaxed">
                The explorer could not resolve one or more previous outputs. Input addresses and
                amounts shown below may be incomplete.
              </p>
            </div>
          </div>
        )}
        {shielding.fullyShielded && (
          <div className="border-accent-line bg-accent-soft flex items-start gap-3 border-b px-5 py-4">
            <SakuraMark className="text-accent mt-0.5 size-5 shrink-0" />
            <div>
              <b className="text-accent-strong block text-[13px]">No public transfer value</b>
              <p className="text-ink-muted mt-1 text-[12px] leading-relaxed">
                There are no transparent inputs or outputs, and each used shielded pool has a zero
                public value balance. Sender, recipient and amount stay inside{' '}
                {actionSummary(shielding)}. The transaction and its action counts remain public.
              </p>
            </div>
          </div>
        )}

        {shielding.shieldedOnly && !shielding.fullyShielded && (
          <div className="border-accent-line bg-accent-soft flex items-start gap-3 border-b px-5 py-4">
            <SakuraMark className="text-accent mt-0.5 size-5 shrink-0" />
            <div>
              <b className="text-accent-strong block text-[13px]">Pool value balances are public</b>
              <p className="text-ink-muted mt-1 text-[12px] leading-relaxed">
                Sender and recipient stay inside {actionSummary(shielding)}. Each pool's signed
                value balance is visible on chain, even when balances cancel across pools. The fee
                is shown below only when all values needed to calculate it are available.
              </p>
            </div>
          </div>
        )}

        {shielding.mixed && (
          <div className="border-warning/30 bg-warning-soft flex items-start gap-3 border-b px-5 py-4">
            <EyeOff className="text-warning mt-0.5 size-5 shrink-0" aria-hidden />
            <div>
              <b className="text-warning block text-[13px]">Transparent activity is public</b>
              <p className="text-ink-muted mt-1 text-[12px] leading-relaxed">
                The transparent inputs and outputs below are public. Each shielded pool's signed
                value balance is public too; shielded addresses and individual notes are not.
              </p>
            </div>
          </div>
        )}

        {/* Ironwood and transparent always; other pools only when the transaction uses
            them (this chain activates NU6.3 at height 1, so they're usually empty). */}
        <dl>
          <DataRow label="Ironwood actions">
            <div className="flex items-center justify-between gap-3">
              <span>{shielding.ironwoodActions}</span>
              {shielding.shieldedActions > 0 && (
                <Button
                  size="sm"
                  // Keeps the row as tall as its neighbours.
                  className="-my-2"
                  aria-expanded={decrypting}
                  aria-controls={decrypting ? decryptedId : undefined}
                  onClick={() => setDecryptedTxid(decrypting ? null : tx.txid)}
                >
                  {decrypting ? 'Hide decrypted actions' : 'Decrypt actions'}
                </Button>
              )}
            </div>
          </DataRow>
        </dl>
        {decrypting && <DecryptedActions txid={tx.txid} id={decryptedId} />}
        <dl>
          {shielding.orchardActions > 0 && (
            <DataRow label="Orchard actions">{shielding.orchardActions}</DataRow>
          )}
          {shielding.saplingSpends > 0 && (
            <DataRow label="Sapling spends">{shielding.saplingSpends}</DataRow>
          )}
          {shielding.saplingOutputs > 0 && (
            <DataRow label="Sapling outputs">{shielding.saplingOutputs}</DataRow>
          )}
          <DataRow label="Transparent inputs">{shielding.transparentInputs}</DataRow>
          <DataRow label="Transparent outputs">{shielding.transparentOutputs}</DataRow>
          {pqInputs.length > 0 && <DataRow label="Post-quantum inputs">{pqInputs.length}</DataRow>}
          {pqOutputs.length > 0 && (
            <DataRow label="Post-quantum outputs">{pqOutputs.length}</DataRow>
          )}
          <DataRow label="Fee">
            {fee.kind === 'coinbase'
              ? 'No fee (coinbase)'
              : fee.kind === 'unknown'
                ? `Unknown: ${fee.reason}`
                : `${formatZecAmount(fee.zatoshi)} (${fee.zatoshi.toLocaleString()} zatoshi)`}
          </DataRow>
        </dl>

        {!shielding.shieldedOnly && !shielding.mixed && transparentInputsComplete && (
          <PanelNote>
            Fully transparent. Every input, output, address and amount is public chain data.
          </PanelNote>
        )}
        {!shielding.shieldedOnly && !shielding.mixed && !transparentInputsComplete && (
          <PanelNote>
            Fully transparent, but some public input addresses and amounts could not be retrieved.
          </PanelNote>
        )}
      </Panel>

      {tx.vin.length > 0 && <PublicInputs vin={tx.vin} accounts={accounts.data} />}

      {pqInputs.length > 0 && (
        <PostQuantumRows
          eyebrow="POST-QUANTUM INPUTS"
          accounts={accounts.data}
          rows={pqInputs.map((input, index) => ({
            key: `${input.txid}:${input.vout}`,
            n: index,
            to: `/explorer/tx/${input.txid}`,
            ...(input.address === undefined ? {} : { address: input.address }),
            ...(input.valueZat === undefined ? {} : { valueZat: input.valueZat }),
          }))}
        />
      )}

      {tx.vout.length > 0 && (
        <Panel
          eyebrow="PUBLIC OUTPUTS"
          title={`${tx.vout.length} transparent output${tx.vout.length === 1 ? '' : 's'}`}
        >
          <DataTable columns={IO_COLUMNS}>
            {tx.vout.map((out, index) => {
              const address = out.scriptPubKey?.addresses[0];
              return (
                <Row
                  key={out.n}
                  index={index}
                  {...(address ? { to: `/explorer/address/${address}` } : {})}
                >
                  <td className="text-ink-muted tabular-nums">{out.n}</td>
                  <td>
                    {address ? (
                      <Link
                        to={`/explorer/address/${address}`}
                        className="text-accent-strong font-mono hover:underline"
                      >
                        <span className="block truncate">{address}</span>
                      </Link>
                    ) : (
                      <span className="text-ink-muted block truncate font-mono">—</span>
                    )}
                    {address && <AccountLabel accounts={accounts.data} address={address} />}
                  </td>
                  <NumCell className="font-semibold">
                    {out.valueZat === undefined ? '—' : formatZecAmount(BigInt(out.valueZat))}
                  </NumCell>
                </Row>
              );
            })}
          </DataTable>
        </Panel>
      )}

      {pqOutputs.length > 0 && (
        <PostQuantumRows
          eyebrow="POST-QUANTUM OUTPUTS"
          accounts={accounts.data}
          rows={pqOutputs.map((output) => ({
            key: String(output.n),
            n: output.n,
            ...(output.address === undefined ? {} : { address: output.address }),
            ...(output.valueZat === undefined ? {} : { valueZat: output.valueZat }),
          }))}
        />
      )}

      <Panel eyebrow="DETAILS" title="Transaction header">
        <dl>
          <DataRow label="Transaction ID">
            <code className="font-mono">{tx.txid}</code>
          </DataRow>
          {tx.blockhash && (
            <DataRow label="Block hash">
              <Link
                to={`/explorer/block/${tx.blockhash}`}
                className="text-accent-strong font-mono hover:underline"
              >
                {tx.blockhash}
              </Link>
            </DataRow>
          )}
          {tx.version !== undefined && <DataRow label="Version">{tx.version}</DataRow>}
          {tx.versiongroupid && (
            <DataRow label="Version group">
              <code className="font-mono">{tx.versiongroupid}</code>
            </DataRow>
          )}
          {tx.expiryheight !== undefined && (
            <DataRow label="Expiry height">{tx.expiryheight.toLocaleString()}</DataRow>
          )}
          {tx.locktime !== undefined && <DataRow label="Lock time">{tx.locktime}</DataRow>}
        </dl>
      </Panel>
    </div>
  );
}
