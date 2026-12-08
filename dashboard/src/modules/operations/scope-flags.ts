export const scopeFlags = ({ project, environment }: { readonly project: string; readonly environment: string }) =>
  `--project ${project} --env ${environment}`;
