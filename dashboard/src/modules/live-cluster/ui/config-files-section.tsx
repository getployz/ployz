import type { ConfigMount, PatchEdit } from "@ployz/sdk";
import { useState } from "react";
import { Badge } from "#/components/ui/badge";
import { Button } from "#/components/ui/button";
import { Dialog, DialogContent, DialogFooter, DialogHeader, DialogTitle } from "#/components/ui/dialog";
import { Field, FieldError, FieldLabel } from "#/components/ui/field";
import { Input } from "#/components/ui/input";
import { Textarea } from "#/components/ui/textarea";
import { type CanvasService, stagedValue } from "../environment-model";

const NAME = /^[A-Za-z0-9][A-Za-z0-9._-]{0,127}$/u;
const decoder = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true });

/** A file's bytes as text, or null when they aren't UTF-8 and only ployz can change them. */
export function configText(content: ReadonlyArray<number>): string | null {
  try {
    return decoder.decode(Uint8Array.from(content));
  } catch {
    return null;
  }
}

const bytesOf = (text: string) => Array.from(new TextEncoder().encode(text));

/** Each file the Service has with its staged edits on it, and where it is mounted. */
function filesOf(service: CanvasService) {
  const files = new Map(service.spec.configs.map((config) => [config.name, config.content] as const));
  const staged = new Map<string, { from: number[] | null; to: number[] | null }>();
  for (const edit of service.edits) {
    if (!("config" in edit)) continue;
    staged.set(edit.config.name, { from: edit.config.from, to: edit.config.to });
    if (edit.config.to === null) files.delete(edit.config.name);
    else files.set(edit.config.name, edit.config.to);
  }
  const mountEdit = stagedValue(service.edits, "config_mounts");
  return { files, staged, mounts: mountEdit?.to ?? service.spec.container.config_mounts, mountsFrom: mountEdit?.from ?? service.spec.container.config_mounts, mountsStaged: mountEdit !== undefined };
}

/**
 * A Service's config files: each one's content and where its containers read it. Saving stages the file and its mount,
 * which a Deploy signs with every byte named by its digest.
 */
export function ConfigFilesSection({ service, disabled, onStage }: {
  service: CanvasService;
  disabled: boolean;
  onStage: (edit: PatchEdit, also?: PatchEdit[]) => void;
}) {
  const { files, staged, mounts, mountsFrom, mountsStaged } = filesOf(service);
  const [editing, setEditing] = useState<{ name: string; isNew: boolean } | null>(null);
  const original = (name: string) => service.spec.configs.find((config) => config.name === name)?.content ?? null;
  const fromOf = (name: string) => staged.get(name)?.from ?? original(name);

  const save = (name: string, text: string, target: string | null) => {
    const config: PatchEdit = { config: { name, from: fromOf(name), to: bytesOf(text) } };
    const mounted = mounts.some((mount) => mount.config_name === name);
    if (target === null || mounted) return onStage(config);
    const mount: ConfigMount = { config_name: name, target, uid: null, gid: null, mode: null };
    onStage({ config_mounts: { from: mountsFrom, to: [...mounts, mount] } }, [config]);
  };
  const remove = (name: string) => {
    const kept = mounts.filter((mount) => mount.config_name !== name);
    const config: PatchEdit = { config: { name, from: fromOf(name), to: null } };
    if (kept.length === mounts.length) return onStage(config);
    onStage(config, [{ config_mounts: { from: mountsFrom, to: kept } }]);
  };

  return (
    <section className="flex flex-col gap-2">
      <h3 className="flex items-center gap-2 text-sm font-semibold">
        Config files {staged.size > 0 || mountsStaged ? <Badge variant="changed">Staged</Badge> : null}
      </h3>
      {files.size === 0 ? <p className="text-sm text-muted-foreground">{service.name} has no config files.</p> : (
        <ul className="flex flex-col gap-1">
          {[...files].map(([name, content]) => {
            const target = mounts.find((mount) => mount.config_name === name)?.target ?? null;
            return (
              <li key={name} className="flex items-center gap-2 text-sm">
                <span className="min-w-0 flex-1 truncate font-mono text-xs">{name}</span>
                <span className="truncate font-mono text-xs text-muted-foreground">{target ?? "not mounted"}</span>
                <span className="shrink-0 text-xs text-muted-foreground">{content.length} B</span>
                {configText(content) === null ? null
                  : <Button variant="ghost" size="xs" disabled={disabled} onClick={() => setEditing({ name, isNew: false })}>Edit</Button>}
                <Button variant="ghost" size="xs" disabled={disabled} onClick={() => remove(name)}>Remove</Button>
              </li>
            );
          })}
        </ul>
      )}
      <div><Button variant="outline" size="sm" disabled={disabled} onClick={() => setEditing({ name: "", isNew: true })}>Add config file</Button></div>
      {editing === null ? null : (
        <ConfigFileDialog
          name={editing.name}
          isNew={editing.isNew}
          text={editing.isNew ? "" : configText(files.get(editing.name) ?? []) ?? ""}
          taken={new Set(files.keys())}
          onClose={() => setEditing(null)}
          onSave={(name, text, target) => { save(name, text, target); setEditing(null); }}
        />
      )}
    </section>
  );
}

function ConfigFileDialog({ name: initialName, isNew, text: initialText, taken, onClose, onSave }: {
  name: string;
  isNew: boolean;
  text: string;
  taken: ReadonlySet<string>;
  onClose: () => void;
  onSave: (name: string, text: string, target: string | null) => void;
}) {
  const [name, setName] = useState(initialName);
  const [target, setTarget] = useState("");
  const [text, setText] = useState(initialText);
  const [problem, setProblem] = useState<string | null>(null);
  const submit = () => {
    const typed = name.trim();
    if (isNew && !NAME.test(typed)) return setProblem("A file name is letters, digits, dots, hyphens and underscores.");
    if (isNew && taken.has(typed)) return setProblem(`${typed} already exists.`);
    const path = target.trim() === "" ? `/${typed}` : target.trim();
    if (isNew && !path.startsWith("/")) return setProblem("Mount it at an absolute path, such as /etc/app.toml.");
    onSave(typed, text, isNew ? path : null);
  };
  return (
    <Dialog open onOpenChange={(open) => { if (!open) onClose(); }}>
      <DialogContent className="sm:max-w-2xl">
        <DialogHeader><DialogTitle>{isNew ? "Add config file" : `Edit ${initialName}`}</DialogTitle></DialogHeader>
        <form id="config-file" className="flex flex-col gap-3" onSubmit={(event) => { event.preventDefault(); submit(); }}>
          {isNew ? <>
            <Field>
              <FieldLabel htmlFor="config-name">Name</FieldLabel>
              <Input id="config-name" className="font-mono" autoFocus value={name} placeholder="app.toml" onChange={(event) => setName(event.target.value)} />
            </Field>
            <Field>
              <FieldLabel htmlFor="config-target">Mounted at</FieldLabel>
              <Input id="config-target" className="font-mono" value={target} placeholder={`/${name.trim() || "app.toml"}`} onChange={(event) => setTarget(event.target.value)} />
            </Field>
          </> : null}
          <Field data-invalid={problem !== null}>
            <FieldLabel htmlFor="config-content">Content</FieldLabel>
            <Textarea id="config-content" className="min-h-64 font-mono" value={text} onChange={(event) => setText(event.target.value)} />
            {problem !== null ? <FieldError>{problem}</FieldError> : null}
          </Field>
        </form>
        <DialogFooter>
          <Button variant="outline" onClick={onClose}>Cancel</Button>
          <Button type="submit" form="config-file">Stage file</Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
