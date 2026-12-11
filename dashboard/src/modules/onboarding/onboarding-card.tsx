import type { ReactNode } from "react";
import { CheckIcon } from "lucide-react";
import { Card, CardAction, CardContent, CardFooter, CardHeader, CardTitle } from "#/components/ui/card";
import { cn } from "#/lib/utils";

/** The one card onboarding shows, over an empty canvas on welcome and over the staged canvas after. */
export function OnboardingCard({ title, action, footer, children }: {
  title: ReactNode;
  action?: ReactNode;
  footer?: ReactNode;
  children: ReactNode;
}) {
  return (
    <Card aria-labelledby="onboarding-title" className="shadow-lg animate-in fade-in-0 slide-in-from-bottom-2 duration-300">
      <CardHeader>
        <CardTitle><h2 id="onboarding-title">{title}</h2></CardTitle>
        {action ? <CardAction>{action}</CardAction> : null}
      </CardHeader>
      <CardContent>{children}</CardContent>
      {footer ? <CardFooter>{footer}</CardFooter> : null}
    </Card>
  );
}

export type StepState = "done" | "active" | "waiting";

export function OnboardingSteps({ children }: { children: ReactNode }) {
  return <ol className="flex flex-col">{children}</ol>;
}

export function OnboardingStep({ n, state, label, children }: {
  n: number;
  state: StepState;
  label: ReactNode;
  children?: ReactNode;
}) {
  return (
    <li className="group/step relative flex gap-3 pb-5 last:pb-0">
      <span aria-hidden className="absolute top-7 bottom-1 left-3 w-px bg-border group-last/step:hidden" />
      <span
        aria-hidden
        className={cn(
          "relative flex size-6 shrink-0 items-center justify-center rounded-full border bg-background text-xs tabular-nums transition-colors duration-300",
          state === "done" && "border-success bg-success text-background",
          state === "active" && "border-foreground text-foreground",
          state === "waiting" && "text-muted-foreground",
        )}
      >
        {state === "done" ? <CheckIcon className="size-3.5 animate-in zoom-in-50 duration-300" /> : n}
      </span>
      <div className="flex min-w-0 flex-1 flex-col gap-3 pt-0.5">
        <span className={cn("text-sm", state === "active" ? "font-medium" : state === "waiting" && "text-muted-foreground")}>
          {label}
          <span className="sr-only">{state === "done" ? ", done" : state === "active" ? ", current step" : ""}</span>
        </span>
        {state === "active" && children ? <div className="min-w-0 animate-in fade-in-0 duration-300">{children}</div> : null}
      </div>
    </li>
  );
}
