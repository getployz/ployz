import { useId, useState } from "react";
import { ChevronRightIcon } from "lucide-react";
import type { ServiceRouteLogin } from "@ployz/sdk";
import { parseServiceSetting } from "@ployz/sdk/config";
import { Button } from "#/components/ui/button";
import { Checkbox } from "#/components/ui/checkbox";
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "#/components/ui/collapsible";
import { Field, FieldContent, FieldDescription, FieldError, FieldLabel, FieldSeparator } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Switch } from "#/components/ui/switch";
import { Textarea } from "#/components/ui/textarea";

type LoginDraft = { on: boolean; paths: string; only: boolean; header: string };

const admitted = (login: ServiceRouteLogin) => {
  try {
    parseServiceSetting("managedHostnameValue", { prefix: "login", targetPort: null, login });
    return true;
  } catch {
    return false;
  }
};

const lines = (text: string) => text.split("\n").map((line) => line.trim()).filter((line) => line !== "");

function loginOf(draft: LoginDraft): ServiceRouteLogin | null {
  if (!draft.on) return null;
  const paths = lines(draft.paths);
  const header = draft.header.trim();
  const login: ServiceRouteLogin = {};
  if (paths.length > 0 && draft.only) login.only = paths;
  if (paths.length > 0 && !draft.only) login.open = paths;
  if (header !== "") login.userHeader = header;
  return login;
}

const loginKey = (login: ServiceRouteLogin | null) =>
  login === null ? null : JSON.stringify([login.open ?? [], login.only ?? [], login.userHeader ?? ""]);

export type LoginChange = { kind: "keep" } | { kind: "remove" } | { kind: "set"; login: ServiceRouteLogin };

export type LoginSource = { hostname: string; login: ServiceRouteLogin };

const changed = (initial: ServiceRouteLogin | null, next: ServiceRouteLogin | null): LoginChange =>
  loginKey(initial) === loginKey(next) ? { kind: "keep" } : next === null ? { kind: "remove" } : { kind: "set", login: next };

function problems(draft: LoginDraft) {
  const paths = lines(draft.paths);
  const header = draft.header.trim();
  return {
    paths: !draft.on || admitted({ open: paths }) ? undefined : "Enter paths like /api/send or /webhook/*.",
    header: !draft.on || header === "" || admitted({ userHeader: header }) ? undefined : "Enter a header name like X-WEBAUTH-USER.",
  };
}

const draftOf = (login: ServiceRouteLogin | null): LoginDraft => ({
  on: login !== null,
  paths: (login?.only ?? login?.open ?? []).join("\n"),
  only: (login?.only?.length ?? 0) > 0,
  header: login?.userHeader ?? "",
});

export function useDomainLogin(current: ServiceRouteLogin | null, loginFrom: LoginSource | null = null) {
  const [initial] = useState(current);
  const [edited, setEdited] = useState<LoginDraft | null>(null);
  const draft = edited ?? draftOf(loginFrom?.login ?? initial);
  const [checked, setChecked] = useState(false);
  const found = problems(draft);
  const valid = found.paths === undefined && found.header === undefined;
  const chosen = loginOf(draft);
  return {
    draft,
    loginFrom,
    shown: checked ? found : { paths: undefined, header: undefined },
    change: (next: Partial<LoginDraft>) => setEdited({ ...draft, ...next }),
    check: () => setChecked(true),
    login: !valid ? null : loginFrom === null ? changed(initial, chosen)
      : chosen === null ? { kind: "remove" } as const : { kind: "set", login: chosen } as const,
  };
}

export type DomainLoginState = ReturnType<typeof useDomainLogin>;

export function DomainLoginFields({ state }: { state: DomainLoginState }) {
  const id = useId();
  const { draft, change, shown, check, loginFrom } = state;
  const hasOptions = draft.paths.trim() !== "" || draft.header.trim() !== "";
  return (
    <>
      <FieldSeparator />
      <Field orientation="horizontal">
        <FieldContent>
          <FieldLabel htmlFor={`${id}-login`}>Require Ployz login</FieldLabel>
          {loginFrom !== null && !draft.on ? (
            <FieldDescription className="text-warning">Anyone can open it. {loginFrom.hostname} requires login.</FieldDescription>
          ) : (
            <FieldDescription>Only people trusted on your Servers can open it.</FieldDescription>
          )}
        </FieldContent>
        <Switch id={`${id}-login`} checked={draft.on} onCheckedChange={(on) => change({ on })} />
      </Field>
      {draft.on ? (
        <Collapsible defaultOpen={hasOptions} className="flex flex-col gap-4">
          <CollapsibleTrigger render={<Button type="button" variant="ghost" size="sm" className="group self-start" />}>
            Login options
            <ChevronRightIcon data-icon="inline-end" className="transition-transform group-data-[panel-open]:rotate-90" />
          </CollapsibleTrigger>
          <CollapsibleContent className="flex flex-col gap-4">
            <Field data-invalid={shown.paths ? true : undefined}>
              <FieldLabel htmlFor={`${id}-paths`}>{draft.only ? "Login paths" : "Open paths"}</FieldLabel>
              <FieldDescription>
                {draft.only ? "Only these need signing in." : "Anyone can reach these without signing in."}
              </FieldDescription>
              <Textarea id={`${id}-paths`} className="font-mono" rows={3} placeholder="/webhook/*" spellCheck={false}
                aria-invalid={shown.paths ? true : undefined} value={draft.paths}
                onChange={(event) => change({ paths: event.target.value })} onBlur={check} />
              {shown.paths ? <FieldError>{shown.paths}</FieldError> : null}
            </Field>
            <Field orientation="horizontal">
              <Checkbox id={`${id}-only`} checked={draft.only} onCheckedChange={(only) => change({ only })} />
              <FieldLabel htmlFor={`${id}-only`}>Require login only on these paths</FieldLabel>
            </Field>
            <Field data-invalid={shown.header ? true : undefined}>
              <FieldLabel htmlFor={`${id}-header`}>User header</FieldLabel>
              <FieldDescription>Your app gets the email of who signed in.</FieldDescription>
              <Input id={`${id}-header`} className="font-mono" placeholder="X-WEBAUTH-USER" spellCheck={false} autoComplete="off"
                aria-invalid={shown.header ? true : undefined} value={draft.header}
                onChange={(event) => change({ header: event.target.value })} onBlur={check} />
              {shown.header ? <FieldError>{shown.header}</FieldError> : null}
            </Field>
          </CollapsibleContent>
        </Collapsible>
      ) : null}
    </>
  );
}
