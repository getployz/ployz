import { ExternalLinkIcon } from "lucide-react";
import { Popover, PopoverContent, PopoverTrigger } from "#/components/ui/popover";

const PERMISSIONS = [
  { key: "zone", type: "read" },
  { key: "dns", type: "edit" },
  { key: "argotunnel", type: "edit" },
];

/** Cloudflare's create-token page with the three permissions Cloudflare Tunnel setup needs already ticked. */
export const CLOUDFLARE_TOKEN_URL = `https://dash.cloudflare.com/profile/api-tokens?${new URLSearchParams({
  permissionGroupKeys: JSON.stringify(PERMISSIONS),
  accountId: "*",
  zoneId: "all",
  name: "Ployz",
}).toString()}`;

/** The token field's hint wherever Cloud asks for a Cloudflare token: a link that makes one, and what happens with it. */
export function CloudflareTokenHelp() {
  return (
    <span className="flex flex-wrap items-center gap-x-3 gap-y-1">
      <a href={CLOUDFLARE_TOKEN_URL} target="_blank" rel="noreferrer" className="inline-flex items-center gap-1 text-foreground underline underline-offset-4">
        Create a token in Cloudflare
        <ExternalLinkIcon aria-hidden className="size-3.5" />
      </a>
      <span>Used once, never stored.</span>
      <Popover>
        <PopoverTrigger className="underline underline-offset-4">
          How it works
        </PopoverTrigger>
        <PopoverContent align="start" className="w-80">
          <ol className="flex list-decimal flex-col gap-1.5 pl-4">
            <li>Your domain's DNS must be on Cloudflare.</li>
            <li>The link opens Cloudflare with Zone Read, DNS Edit and Cloudflare Tunnel Edit ticked. Create the token and paste it here.</li>
            <li>Ployz makes one tunnel and one <span className="font-mono">*.your-domain</span> DNS record. With no server yet, it waits for your first one.</li>
            <li>Your servers open no ports. Visitors arrive through Cloudflare.</li>
          </ol>
        </PopoverContent>
      </Popover>
    </span>
  );
}
