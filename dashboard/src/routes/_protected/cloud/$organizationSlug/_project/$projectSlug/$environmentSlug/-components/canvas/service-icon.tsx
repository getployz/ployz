import { Link2Icon, PackageIcon, TerminalIcon } from "lucide-react";
import { GitHubMarkIcon } from "#/components/icons/github-mark";
import { type ServiceListing } from "#/modules/config-store/store-view-types";

/** The glyph for where a Service's image comes from. */
export function serviceIcon(source: ServiceListing["source"]) {
  switch (source) {
    case "empty":
    case "uploaded":
      return <TerminalIcon />;
    case "git":
      return <GitHubMarkIcon />;
    case "image":
      return <PackageIcon />;
    case "image_from":
      return <Link2Icon />;
  }
}
