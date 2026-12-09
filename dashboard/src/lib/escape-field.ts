const FIELD = [
  "input:not([type=button],[type=checkbox],[type=color],[type=file],[type=image],[type=radio],[type=range],[type=reset],[type=submit])",
  "textarea",
  "select",
  "[contenteditable=''],[contenteditable=true],[contenteditable=plaintext-only]",
  "[role=combobox],[role=searchbox],[role=spinbutton],[role=textbox]",
].join(",");

export function leaveFieldOnEscape(target: EventTarget | null, panel: Element | null): boolean {
  if (!(panel instanceof HTMLElement) || !(target instanceof Element) || target === panel || !panel.contains(target)) return false;
  const field = target.closest(FIELD);
  if (!field || !panel.contains(field)) return false;
  if (field.getAttribute("aria-expanded") !== "true") panel.focus({ preventScroll: true });
  return true;
}

export function leaveField(field: Element) {
  field.parentElement?.closest<HTMLElement>("[tabindex]")?.focus({ preventScroll: true });
}
