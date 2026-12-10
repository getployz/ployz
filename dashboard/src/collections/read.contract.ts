import { Schema } from "effect";
import { namesOf, orgChanges, orgCollections } from "./registry";
import { storeViewNames } from "#/modules/config-store/store.change-sources";

/**
 * An Organization's id and an xid8 horizon from its change log: every change before it has been read. A cursor read
 * against another Organization, as a reused slug names after a delete, reads in full.
 */
export const changeCursorSchema = Schema.String.check(Schema.isMaxLength(64));

export const collectionNames = namesOf(orgCollections);

export const collectionReadInput = Schema.Struct({
  table: Schema.Literals(collectionNames),
  userId: Schema.String,
  organizationSlug: Schema.String,
  since: Schema.optional(changeCursorSchema),
});

export type CollectionReadInput = typeof collectionReadInput.Type;
export type CollectionName = CollectionReadInput["table"];

export const orgStoreBatchReadInput = Schema.Struct({
  userId: Schema.String,
  organizationSlug: Schema.String,
});

export type OrgStoreBatchReadInput = typeof orgStoreBatchReadInput.Type;

type OrgCollectionRow<Name extends CollectionName> =
  Extract<(typeof orgCollections)[number], { readonly name: Name }> extends { key: (row: infer Row) => string }
    ? Row
    : never;

export type OrgStoreBatchRead = {
  [K in CollectionName]: { full: true; rows: OrgCollectionRow<K>[]; cursor: string };
};

/**
 * What a change stream event names: an Org Store collection, another change a feature declares (`organization` for
 * the organization state read, `server_upgrade` for the Servers' latest Upgrade attempts), or a Config Store table
 * family, each of which refreshes the Store views its tables back.
 */
export const changeNameSchema = Schema.Literals([...collectionNames, ...namesOf(orgChanges), ...storeViewNames]);
export type ChangeName = typeof changeNameSchema.Type;

/** A collection read. `full` replaces every row; otherwise drop `deleted`, then upsert `rows`. `cursor` is the next `since`. */
export type CollectionRead<Row> =
  | { full: true; rows: Row[]; cursor: string }
  | { full: false; rows: Row[]; deleted: string[]; cursor: string };
