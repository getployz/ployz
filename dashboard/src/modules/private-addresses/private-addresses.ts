/** One deployed Service's Private DNS name, with the Environment and Namespace it runs in. */
export type PrivateAddress = {
  readonly project: string;
  readonly environment: string;
  readonly namespace: string;
  readonly service: string;
  /** Its Private DNS name as deployed: a renamed Service keeps the name its containers were created with. */
  readonly name: string;
};

export type PrivateAddresses = {
  readonly addresses: readonly PrivateAddress[];
  /** Environments the Config Store couldn't read back, as `project/environment`. */
  readonly unreadable: readonly string[];
};

export const shortAddress = ({ name }: Pick<PrivateAddress, "name">) => `${name}.internal`;

/** The name that says which Cluster a Service lives in, `NAME.NAMESPACE.CLUSTER.ployz.internal`. */
export const fullAddress = ({ name, namespace }: Pick<PrivateAddress, "name" | "namespace">, cluster: string) =>
  `${name}.${namespace}.${cluster}.ployz.internal`;
