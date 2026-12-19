import { type AnyPgColumn, boolean, index, integer, pgTable, text, unique, uuid } from "drizzle-orm/pg-core";
import { createdAt, updatedAt } from "#/db/tables";
import { organization } from "#/modules/organization/tables";

/**
 * A visual group frame organizing nodes (and nested child groups) on an Environment's canvas: presentation Cloud keeps.
 */
export const environmentCanvasGroup = pgTable(
  "environment_canvas_group",
  {
    id: uuid("id").defaultRandom().primaryKey(),
    organizationId: uuid("organization_id")
      .notNull()
      .references(() => organization.id, { onDelete: "cascade" }),
    // The Environment, as its Namespace `{project}--{environment}`.
    namespace: text("namespace").notNull(),
    parentGroupId: uuid("parent_group_id").references((): AnyPgColumn => environmentCanvasGroup.id, { onDelete: "set null" }),
    name: text("name").notNull(),
    color: text("color").notNull().default("neutral"),
    collapsed: boolean("collapsed").notNull().default(false),
    createdAt,
    updatedAt,
  },
  (table) => [
    index("environment_canvas_group_namespace_idx").on(
      table.organizationId,
      table.namespace,
    ),
    index("environment_canvas_group_organization_id_idx").on(
      table.organizationId,
    ),
    index("environment_canvas_group_parent_group_id_idx").on(
      table.parentGroupId,
    ),
  ],
);

/**
 * Where the canvas draws a Config Store Service, Volume, Config or Group, keyed by the node's id: presentation Cloud keeps.
 */
export const environmentCanvasNodePosition = pgTable(
  "environment_canvas_node_position",
  {
    id: uuid("id").defaultRandom().primaryKey(),
    organizationId: uuid("organization_id")
      .notNull()
      .references(() => organization.id, { onDelete: "cascade" }),
    // The Environment, as its Namespace `{project}--{environment}`.
    namespace: text("namespace").notNull(),
    resourceType: text("resource_type").notNull(),
    resourceId: text("resource_id").notNull(),
    x: integer("x").notNull(),
    y: integer("y").notNull(),
    groupId: uuid("group_id").references(() => environmentCanvasGroup.id, { onDelete: "set null" }),
    createdAt,
    updatedAt,
  },
  (table) => [
    unique().on(table.organizationId, table.namespace, table.resourceType, table.resourceId),
    index("environment_canvas_node_position_namespace_idx").on(
      table.organizationId,
      table.namespace,
    ),
    index("environment_canvas_node_position_organization_id_idx").on(
      table.organizationId,
    ),
    index("environment_canvas_node_position_resource_lookup_idx").on(
      table.resourceType,
      table.resourceId,
    ),
    index("environment_canvas_node_position_group_id_idx").on(
      table.groupId,
    ),
  ],
);
