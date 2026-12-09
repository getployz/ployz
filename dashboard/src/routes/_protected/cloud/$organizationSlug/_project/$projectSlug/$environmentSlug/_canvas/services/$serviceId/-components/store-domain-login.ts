import { Option, Schema } from "effect";
import type { ConfigCommand, DomainRow, ServiceRouteLogin } from "@ployz/sdk";

const StoredLogin = Schema.Struct({
  open: Schema.optional(Schema.Array(Schema.String)),
  only: Schema.optional(Schema.Array(Schema.String)),
  userHeader: Schema.optional(Schema.String),
});
const decodeLogin = Schema.decodeUnknownOption(Schema.Struct({ login: Schema.optional(Schema.NullOr(StoredLogin)) }));

export function domainLogin(domain: DomainRow): ServiceRouteLogin | null {
  const login = Option.getOrUndefined(decodeLogin(domain))?.login;
  return login == null ? null : { open: login.open && [...login.open], only: login.only && [...login.only], userHeader: login.userHeader };
}

export function withLogin<C extends Extract<ConfigCommand, { command: "add_domain" | "set_generated_domain" }>>(
  command: C, login: ServiceRouteLogin | null | undefined,
): C {
  return login === undefined ? command : { ...command, login };
}
