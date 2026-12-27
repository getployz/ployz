import { createContext } from "react";
import type { Deploy } from "./use-deploy";

/** The Environment's one Deploy, for what an open inspector turns on through it. */
export const DeployContext = createContext<Deploy | null>(null);
