import { useQuery } from "@tanstack/react-query";
import { useState } from "react";
import { Link, useNavigate, useRouter } from "@tanstack/react-router";
import { Building2Icon, ChevronsUpDownIcon, HouseIcon, LogOutIcon, PlusIcon, ShieldCheckIcon, UserIcon } from "lucide-react";
import { Button } from "#/components/ui/button";
import {
  useAuth,
  useSignOut,
} from "#/auth/auth.hooks";
import { useTheme } from "#/components/theme-provider";
import { Avatar, AvatarFallback, AvatarImage } from "#/components/ui/avatar";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuGroup,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuRadioGroup,
  DropdownMenuRadioItem,
  DropdownMenuSeparator,
  DropdownMenuSub,
  DropdownMenuSubContent,
  DropdownMenuSubTrigger,
  DropdownMenuTrigger,
} from "#/components/ui/dropdown-menu";
import {
  getDashboardDestination,
  type DashboardScope,
} from "#/components/shell/dashboard-navigation-model";
import { useDashboardSection } from "#/components/shell/use-dashboard-section";
import { organizationStateQueryOptions } from "#/modules/organization/organization-state.queries";
import { toast } from "sonner";
import { NewOrganizationDialog } from "./new-organization-dialog";
import { Result } from "effect";

function getInitials(name: string) {
  return name
    .split(" ")
    .filter(Boolean)
    .slice(0, 2)
    .map((part) => part[0]?.toUpperCase() ?? "")
    .join("");
}

// The slug is what `ployz org use` takes, and it tells apart Organizations that share a name.
function OrganizationLabel({ organization }: { organization: { name: string; slug: string } }) {
  return (
    <span className="min-w-0 max-w-64">
      <span className="block truncate">{organization.name}</span>
      {organization.slug !== organization.name ? (
        <span className="block truncate text-xs text-muted-foreground">{organization.slug}</span>
      ) : null}
    </span>
  );
}

const themes = [
  { value: "system", label: "System" },
  { value: "light", label: "Light" },
  { value: "dark", label: "Dark" },
] as const;

/**
 * As a `row` (the wide rail) its trigger names you and the organization beside the avatar; otherwise it's the avatar alone. `minimal`, on Setup,
 * leaves out Account and Home, which lead past the gate.
 */
export default function DashboardAccountMenu({
  scope,
  side = "bottom",
  variant = "avatar",
  minimal = false,
}: {
  scope: DashboardScope;
  side?: "bottom" | "right";
  variant?: "avatar" | "row";
  minimal?: boolean;
}) {
  const auth = useAuth();
  const signOut = useSignOut();
  const navigate = useNavigate();
  const router = useRouter();
  const { userTheme, setTheme } = useTheme();
  const section = useDashboardSection();
  const current = section === "account" || section === "security";
  const [creating, setCreating] = useState(false);
  const organizations = useQuery(organizationStateQueryOptions(scope.organizationSlug)).data?.organizations ?? [];

  const own = organizations.filter((candidate) => candidate.access === "member");
  const supported = organizations.filter((candidate) => candidate.access === "support");

  function destinationFor(slug: string) {
    // The open agent thread belongs to this Organization, so it stays behind.
    return { ...getDashboardDestination({ kind: "all", organizationSlug: slug }, section), search: { chat: undefined } };
  }

  function switchTo(slug: string) {
    void navigate(destinationFor(slug));
  }

  function preloadOrganization(slug: string) {
    if (slug === scope.organizationSlug) return;
    void router.preloadRoute(destinationFor(slug)).catch(() => {});
  }

  async function handleSignOut() {
    const result = await signOut();

    if (Result.isFailure(result)) {
      toast.error("Couldn't sign out. Try again");
    }
  }

  if (!auth?.user) {
    return null;
  }

  const userName = auth.user.name || auth.user.email || "Account";
  const userEmail = auth.user.email || "";
  const userInitials = getInitials(userName);
  const userImage = auth.user.image ?? undefined;
  const organizationName = organizations.find((candidate) => candidate.slug === scope.organizationSlug)?.name ?? scope.organizationSlug;

  return (
    <DropdownMenu>
      <DropdownMenuTrigger
        aria-label="Open account menu"
        title={variant === "row" ? undefined : userName}
        aria-current={current ? "page" : undefined}
        render={variant === "row"
          // A rail row like the places above: the avatar and the links hold still as the rail changes width.
          ? <button type="button" className="flex h-9 w-full min-w-0 items-center gap-2.5 rounded-md px-1 text-left outline-none hover:bg-muted focus-visible:ring-3 focus-visible:ring-ring aria-expanded:bg-muted aria-[current=page]:bg-muted" />
          : <Button variant="ghost" size="icon-lg" className="size-9 aria-[current=page]:bg-muted" />}
      >
        <Avatar>
          <AvatarImage src={userImage} alt={userName} />
          <AvatarFallback>{userInitials}</AvatarFallback>
        </Avatar>
        {variant === "row" ? (
          <>
            <span className="min-w-0 flex-1">
              <span className="block truncate text-sm font-medium">{userName}</span>
              <span className="block truncate text-xs text-muted-foreground">{organizationName}</span>
            </span>
            <ChevronsUpDownIcon className="size-4 shrink-0 text-muted-foreground" />
          </>
        ) : null}
      </DropdownMenuTrigger>
      <DropdownMenuContent side={side} align="end" className="w-auto min-w-56">
        <div className="flex items-center gap-3 p-2">
          <Avatar size="lg" aria-hidden="true">
            <AvatarImage src={userImage} alt={userName} />
            <AvatarFallback>{userInitials}</AvatarFallback>
          </Avatar>
          <div className="min-w-0 flex-1">
            <p className="truncate text-sm font-medium">{userName}</p>
            <p className="truncate text-xs text-muted-foreground">{userEmail}</p>
          </div>
        </div>

        <DropdownMenuSeparator />
        <DropdownMenuGroup>
          {minimal ? null : (
            <DropdownMenuItem render={<Link to="/cloud/$organizationSlug/~/account" params={{ organizationSlug: scope.organizationSlug }} />}>
              <UserIcon />
              Account
            </DropdownMenuItem>
          )}
          {minimal ? null : (
            <DropdownMenuItem render={<Link to="/cloud/$organizationSlug/~/security" params={{ organizationSlug: scope.organizationSlug }} />}>
              <ShieldCheckIcon />
              Security
            </DropdownMenuItem>
          )}
          <DropdownMenuSub>
            <DropdownMenuSubTrigger>
              <Building2Icon />
              Switch organization
            </DropdownMenuSubTrigger>
            <DropdownMenuSubContent>
              <DropdownMenuRadioGroup value={scope.organizationSlug} onValueChange={switchTo}>
                {own.map((candidate) => (
                  <DropdownMenuRadioItem key={candidate.id} value={candidate.slug}
                    onPointerEnter={() => preloadOrganization(candidate.slug)}
                    onFocus={() => preloadOrganization(candidate.slug)}>
                    <OrganizationLabel organization={candidate} />
                  </DropdownMenuRadioItem>
                ))}
              </DropdownMenuRadioGroup>
              {supported.length > 0 ? (
                <>
                  <DropdownMenuSeparator />
                  <DropdownMenuGroup>
                    <DropdownMenuLabel>Support</DropdownMenuLabel>
                    <DropdownMenuRadioGroup value={scope.organizationSlug} onValueChange={switchTo}>
                      {supported.map((candidate) => (
                        <DropdownMenuRadioItem key={candidate.id} value={candidate.slug}
                          onPointerEnter={() => preloadOrganization(candidate.slug)}
                          onFocus={() => preloadOrganization(candidate.slug)}>
                          <OrganizationLabel organization={candidate} />
                        </DropdownMenuRadioItem>
                      ))}
                    </DropdownMenuRadioGroup>
                  </DropdownMenuGroup>
                </>
              ) : null}
              <DropdownMenuSeparator />
              <DropdownMenuItem onClick={() => setCreating(true)}>
                <PlusIcon />
                New organization
              </DropdownMenuItem>
            </DropdownMenuSubContent>
          </DropdownMenuSub>
        </DropdownMenuGroup>

        <DropdownMenuSeparator />

        <DropdownMenuGroup>
          <DropdownMenuLabel>Theme</DropdownMenuLabel>
          <DropdownMenuRadioGroup value={userTheme} onValueChange={setTheme}>
            {themes.map((theme) => (
              <DropdownMenuRadioItem key={theme.value} value={theme.value}>{theme.label}</DropdownMenuRadioItem>
            ))}
          </DropdownMenuRadioGroup>
        </DropdownMenuGroup>

        <DropdownMenuSeparator />

        {minimal ? null : (
          <DropdownMenuItem render={<Link to="/home" reloadDocument />}>
            <HouseIcon />
            Home
          </DropdownMenuItem>
        )}
        <DropdownMenuItem
          variant="destructive"
          onClick={() => void handleSignOut()}
        >
          <LogOutIcon />
          Log out
        </DropdownMenuItem>
      </DropdownMenuContent>
      {creating && <NewOrganizationDialog onOpenChange={setCreating} />}
    </DropdownMenu>
  );
}
