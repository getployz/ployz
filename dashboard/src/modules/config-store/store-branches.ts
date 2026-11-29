/** A node as the user names it: `data`, not `volumes.data`. */
export const nodeName = (node: string) => node.replace(/^(volumes|configs)\./, "");

/** Each field a Service's `source` row holds, by the Setting that sets it: the source changes as one row. */
export const SOURCE_FIELDS = [["image", "image"], ["repository", "repository"], ["rootDir", "rootDir"], ["registryCredential", "credentials"]] as const;
