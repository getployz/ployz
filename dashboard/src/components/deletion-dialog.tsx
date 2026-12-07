import { useEffect, useEffectEvent, useId, useRef, useState, type ReactNode } from "react";
import { HardDriveIcon, LayersIcon, PackageIcon, ServerIcon, TriangleAlertIcon } from "lucide-react";
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "#/components/ui/alert-dialog";
import { CopyButton } from "#/components/copy-button";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";
import { Field, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Spinner } from "#/components/ui/spinner";
import { useMinute } from "#/hooks/use-minute";
import { toErrorMessage } from "#/lib/error-message";
import type { DeletionCheck, DeletionItem } from "#/modules/config-store/deletion";
import { keptAnswer, type Kept } from "#/modules/passkeys/kept-answer";
import { PasskeyDeclined } from "#/modules/passkeys/passkey-statement";
import { lossMoment } from "#/utils/relative-time";

type Deletes<Evidence> = () => Promise<void | DeletionCheck<Evidence>>;

export type DeletionCallbacks<Evidence> = {
  /** Runs when the dialog opens: everything that goes, as the servers see it now. */
  load: () => Promise<DeletionCheck<Evidence>>;
} & ({
  /** Starts the deletion from the evidence shown. Resolves with a fresh check when the servers changed; the dialog asks again. */
  confirm: (evidence: Evidence) => Promise<void | DeletionCheck<Evidence>>;
} | {
  /** Asks the person to approve the evidence shown, and resolves with the call that starts the deletion. A call that fails is tried again with the same approval. */
  approve: (evidence: Evidence) => Promise<Deletes<Evidence>>;
});

export type DeletionDialogProps<Evidence> = {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  /** The question in the button's words, such as "Delete staging?". */
  title: string;
  /** Where it all is, and what the user types to confirm: "shop/staging". */
  place: string;
  confirmLabel: string;
  /** The button while the deletion runs, such as "Removing". Defaults to `confirmLabel`. */
  pendingLabel?: string;
  /** What Cloud knows goes, shown while the servers are asked; the servers' additions to it are new. None for a list only
   *  the servers know, such as a server's volumes. */
  items?: readonly DeletionItem[];
  /** Replaces "You're deleting from {place}:", given the items as listed now: empty until the check is in. */
  sentence?: (items: readonly DeletionItem[]) => ReactNode;
  callbacks: DeletionCallbacks<Evidence>;
  /** What a failed confirm shows in place of its message: `null` for nothing, `undefined` to keep the message. */
  failed?: (error: Error) => ReactNode | undefined;
};

/** Every thing that goes, by name, and the user types where it is. */
export function DeletionDialog<Evidence>(props: DeletionDialogProps<Evidence>) {
  if (!props.open) return null;
  return <OpenDeletionDialog {...props} />;
}

type Check<Evidence> = { status: "checking" } | { status: "ready"; evidence: Evidence } | { status: "failed"; message: string };

const FAILED = "Something went wrong. Try again.";

function OpenDeletionDialog<Evidence>({ onOpenChange, title, place, confirmLabel, pendingLabel = confirmLabel, items: known, sentence, callbacks, failed }:
  Omit<DeletionDialogProps<Evidence>, "open">) {
  const inputId = useId();
  const [typed, setTyped] = useState("");
  const [items, setItems] = useState(known ?? []);
  const [fresh, setFresh] = useState<ReadonlySet<string>>(new Set());
  const [changed, setChanged] = useState(false);
  const [check, setCheck] = useState<Check<Evidence>>({ status: "checking" });
  const [pending, setPending] = useState<"approving" | "deleting" | null>(null);
  // Why the last confirm failed: what the servers reported still stands, so Delete stays for another try.
  const [failure, setFailure] = useState<ReactNode>(null);
  const approved = useRef<Kept<Deletes<Evidence>> | null>(null);
  const [again, setAgain] = useState(false);
  const loadOnOpen = useEffectEvent(() => reload(known));

  useEffect(() => {
    void loadOnOpen();
  }, []);

  /** Shows a check. Whatever it adds to the list it's compared with appeared while the user looked, so it is new. */
  function show(next: DeletionCheck<Evidence>, before: readonly DeletionItem[] | undefined) {
    const listed = new Set(before?.map(deletionItemKey));
    setFresh(new Set(before === undefined ? [] : next.items.map(deletionItemKey).filter((key) => !listed.has(key))));
    setItems(next.items);
    setCheck({ status: "ready", evidence: next.evidence });
  }

  async function reload(before: readonly DeletionItem[] | undefined) {
    setCheck({ status: "checking" });
    try {
      show(await callbacks.load(), before);
    } catch (error) {
      setCheck({ status: "failed", message: toErrorMessage(error, FAILED) });
    }
  }

  async function deletes(evidence: Evidence) {
    if ("confirm" in callbacks) {
      setPending("deleting");
      return callbacks.confirm(evidence);
    }
    setPending("approving");
    approved.current = await keptAnswer(approved.current, "", () => callbacks.approve(evidence));
    setPending("deleting");
    return approved.current.answer();
  }

  async function confirm() {
    if (check.status !== "ready" || typed !== place || pending !== null) return;
    setFailure(null);
    try {
      const next = await deletes(check.evidence);
      if (!next) {
        onOpenChange(false);
        return;
      }
      // The servers changed: what they show now needs reading, and typing, again.
      approved.current = null;
      show(next, items);
      setTyped("");
      setChanged(true);
    } catch (error) {
      if (error instanceof PasskeyDeclined) approved.current = null;
      const shown = error instanceof Error ? failed?.(error) : undefined;
      setFailure(shown === undefined ? <p role="alert" className="text-sm text-destructive">{toErrorMessage(error, FAILED)}</p> : shown);
    } finally {
      setAgain(approved.current !== null);
      setPending(null);
    }
  }

  return (
    <AlertDialog open onOpenChange={onOpenChange}>
      <AlertDialogContent
        render={<form aria-busy={pending !== null} onSubmit={(event) => { event.preventDefault(); void confirm(); }} />}
        className="sm:max-w-md"
      >
        <AlertDialogHeader>
          <AlertDialogTitle className="flex items-center gap-2">
            <TriangleAlertIcon className="size-4 text-destructive" />
            {title}
          </AlertDialogTitle>
          <AlertDialogDescription>
            {sentence?.(items) ?? (items.length === 0
              ? check.status === "ready"
                ? <><span className="text-foreground">{place}</span> is empty: nothing else goes with it.</>
                : <>You're <span className="text-destructive">deleting</span> <span className="text-foreground">{place}</span>.</>
              : <>You're <span className="text-destructive">deleting</span> from <span className="text-foreground">{place}</span>:</>)}
          </AlertDialogDescription>
          {check.status === "failed" ? (
            <p role="alert" className="text-sm text-destructive">
              {check.message}{" "}
              <Button type="button" variant="link" className="h-auto p-0 text-destructive underline" onClick={() => void reload(known)}>
                Retry
              </Button>
            </p>
          ) : null}
          {failure}
          {changed && fresh.size === 0 ? (
            <p className="text-sm text-warning">Your servers changed since you opened this.</p>
          ) : null}
        </AlertDialogHeader>
        {items.length > 0 || check.status === "checking" ? <DeletionList items={items} fresh={fresh} checking={check.status === "checking"} /> : null}
        <Field>
          {/* Inline text, not a flex row: a long name wraps instead of squeezing "Type" into "Typ e". */}
          <FieldLabel htmlFor={inputId} className="block w-full font-normal leading-relaxed">
            Type <strong className="font-mono font-medium break-all">{place}</strong>{" "}
            {/* A button inside the label copies without focusing the input. */}
            <CopyButton value={place} label={`Copy ${place}`} className="-my-1 align-middle" />{" "}
            to confirm
          </FieldLabel>
          <Input id={inputId} aria-label={`Type ${place} to confirm`} autoFocus autoComplete="off" spellCheck={false} placeholder={place} value={typed}
            onChange={(event) => setTyped(event.target.value)} />
        </Field>
        <AlertDialogFooter>
          <AlertDialogCancel type="button" disabled={pending !== null}>Cancel</AlertDialogCancel>
          <AlertDialogAction type="submit" variant="destructive" disabled={check.status !== "ready" || typed !== place || pending !== null}>
            {pending === null ? null : <Spinner data-icon="inline-start" />}
            {pending === "deleting" ? pendingLabel : again ? "Try again" : confirmLabel}
          </AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
}

const KIND_ICON = {
  service: <PackageIcon />,
  volume: <HardDriveIcon />,
  environment: <LayersIcon />,
  project: <LayersIcon />,
  server: <ServerIcon />,
} satisfies Record<DeletionItem["kind"], ReactNode>;

export function deletionItemKey(item: DeletionItem) {
  return `${item.kind}\0${item.name}\0${item.detail ?? ""}\0${item.lostAfter?.getTime() ?? ""}`;
}

export type DeletionRow =
  | { type: "item"; item: DeletionItem; isNew: boolean }
  | { type: "group"; kind: DeletionItem["kind"]; label: string; members: readonly DeletionItem[]; bytes?: number };

const SHOW_ALL_UP_TO = 4;
const NAMED_VOLUMES = 2;
const GROUPED_KINDS = ["service", "environment", "project", "server"] as const;

const plural = (count: number, word: string) =>
  `${count} ${word}${count === 1 ? "" : "s"}`;

/**
 * Up to four things are all named. Past that, name what can't come back (anything new, then the biggest volumes) and
 * count the rest, one row per kind.
 */
export function deletionRows(items: readonly DeletionItem[], fresh: ReadonlySet<string>): DeletionRow[] {
  const isNew = (item: DeletionItem) => fresh.has(deletionItemKey(item));
  const named = (list: readonly DeletionItem[]): DeletionRow[] =>
    list.map((item) => ({ type: "item", item, isNew: isNew(item) }));
  const volumes = items.filter((item) => !isNew(item) && item.kind === "volume")
    .sort((a, b) => (b.bytes ?? -1) - (a.bytes ?? -1));
  const others = GROUPED_KINDS.map((kind) => ({ kind, members: items.filter((item) => !isNew(item) && item.kind === kind) }));
  if (items.length <= SHOW_ALL_UP_TO) {
    return named([...items.filter(isNew), ...volumes, ...others.flatMap(({ members }) => members)]);
  }
  const rest = volumes.slice(NAMED_VOLUMES);
  const restBytes = rest.every((item) => item.bytes !== undefined)
    ? rest.reduce((sum, item) => sum + (item.bytes ?? 0), 0)
    : undefined;
  return [
    ...named(items.filter(isNew)),
    ...named(volumes.slice(0, NAMED_VOLUMES)),
    ...(rest.length > 0
      ? [{ type: "group" as const, kind: "volume" as const, label: `${rest.length} more ${rest.length === 1 ? "volume" : "volumes"}`, members: rest, bytes: restBytes }]
      : []),
    ...others.flatMap(({ kind, members }): DeletionRow[] =>
      members.length > 0 ? [{ type: "group", kind, label: plural(members.length, kind), members }] : []),
  ];
}

function DeletionList({ items, fresh, checking }: { items: readonly DeletionItem[]; fresh: ReadonlySet<string>; checking: boolean }) {
  const [open, setOpen] = useState<ReadonlySet<string>>(new Set());
  return (
    <ul aria-busy={checking} className="flex max-h-72 flex-col gap-2.5 overflow-y-auto rounded-lg border p-3">
      {deletionRows(items, fresh).flatMap((row) => {
        if (row.type === "item") return [<ItemRow key={deletionItemKey(row.item)} item={row.item} isNew={row.isNew} />];
        const shown = open.has(row.kind);
        return [
          <li key={`group:${row.kind}`} className="flex items-center gap-3 text-sm">
            <span className="flex text-muted-foreground [&_svg]:size-4">{KIND_ICON[row.kind]}</span>
            <span className="min-w-0 flex-1 truncate">{row.label}</span>
            {row.bytes !== undefined ? <span className="text-muted-foreground">{formatBytes(row.bytes)}</span> : null}
            <Button type="button" variant="link" className="h-auto p-0 text-muted-foreground" aria-expanded={shown}
              aria-label={`${shown ? "Hide" : "Show"} ${row.label}`}
              onClick={() => setOpen((current) => {
                const next = new Set(current);
                if (shown) next.delete(row.kind);
                else next.add(row.kind);
                return next;
              })}>
              {shown ? "Hide" : "Show"}
            </Button>
          </li>,
          ...(shown ? row.members.map((item) => <ItemRow key={deletionItemKey(item)} item={item} isNew={false} />) : []),
        ];
      })}
      {checking ? (
        <li role="status" className="flex items-center gap-3 text-sm text-muted-foreground">
          <Spinner aria-hidden />
          Checking your servers…
        </li>
      ) : null}
    </ul>
  );
}

function ItemRow({ item, isNew }: { item: DeletionItem; isNew: boolean }) {
  return (
    <li className="flex items-center gap-3 text-sm">
      <span className="flex text-muted-foreground [&_svg]:size-4">{item.icon ?? KIND_ICON[item.kind]}</span>
      <span className="min-w-0 flex-1 truncate">{item.name}</span>
      {isNew ? <Badge variant="outline" className="border-warning-border bg-warning-soft text-warning-foreground">New</Badge> : null}
      {item.lostAfter ? <LostAfter detail={item.detail} at={item.lostAfter} />
        : item.detail ? <span className="text-muted-foreground">{item.detail}</span> : null}
      {item.bytes !== undefined ? <span className="text-muted-foreground">{formatBytes(item.bytes)}</span> : null}
    </li>
  );
}

function LostAfter({ detail, at }: { detail: string | undefined; at: Date }) {
  const now = useMinute() ?? new Date();
  return <span className="text-muted-foreground">{[detail, `changes after ${lossMoment(at, now)}`].filter(Boolean).join(" · ")}</span>;
}

const BYTE_UNITS = ["B", "KB", "MB", "GB", "TB"] as const;

export function formatBytes(bytes: number) {
  let value = bytes;
  let unit = 0;
  while (value >= 1024 && unit < BYTE_UNITS.length - 1) {
    value /= 1024;
    unit += 1;
  }
  return `${new Intl.NumberFormat("en-US", { maximumFractionDigits: unit > 0 && value < 100 ? 1 : 0 }).format(value)} ${BYTE_UNITS[unit]}`;
}
