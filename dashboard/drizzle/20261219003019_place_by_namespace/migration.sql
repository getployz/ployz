-- An Environment is its Namespace, `{project}--{environment}`: each row that named one by its Config Store ID names it
-- by Namespace instead, built from the names environment_place kept, and environment_place goes.
ALTER TABLE "organization_token" ADD COLUMN "namespace" text;--> statement-breakpoint
ALTER TABLE "environment_canvas_group" ADD COLUMN "namespace" text;--> statement-breakpoint
ALTER TABLE "environment_canvas_node_position" ADD COLUMN "namespace" text;--> statement-breakpoint
ALTER TABLE "uptime_check" ADD COLUMN "namespace" text;--> statement-breakpoint
ALTER TABLE "analytics_goal" ADD COLUMN "organization_id" text;--> statement-breakpoint
ALTER TABLE "analytics_goal" ADD COLUMN "namespace" text;--> statement-breakpoint
ALTER TABLE "analytics_salt" ADD COLUMN "namespace" text;--> statement-breakpoint
ALTER TABLE "analytics_site" ADD COLUMN "namespace" text;--> statement-breakpoint
UPDATE "organization_token" t SET "namespace" = p."project" || '--' || p."environment" FROM "environment_place" p
  WHERE p."organization_id" = t."organization_id" AND p."environment_id" = t."environment_id"::text;--> statement-breakpoint
UPDATE "environment_canvas_group" t SET "namespace" = p."project" || '--' || p."environment" FROM "environment_place" p
  WHERE p."organization_id" = t."organization_id" AND p."environment_id" = t."environment_id"::text;--> statement-breakpoint
UPDATE "environment_canvas_node_position" t SET "namespace" = p."project" || '--' || p."environment" FROM "environment_place" p
  WHERE p."organization_id" = t."organization_id" AND p."environment_id" = t."environment_id"::text;--> statement-breakpoint
UPDATE "uptime_check" t SET "namespace" = p."project" || '--' || p."environment" FROM "environment_place" p
  WHERE p."organization_id" = t."organization_id" AND p."environment_id" = t."environment_id";--> statement-breakpoint
UPDATE "analytics_site" t SET "namespace" = p."project" || '--' || p."environment" FROM "environment_place" p
  WHERE p."organization_id"::text = t."organization_id" AND p."environment_id" = t."environment_id";--> statement-breakpoint
UPDATE "analytics_salt" t SET "namespace" = p."project" || '--' || p."environment" FROM "environment_place" p
  WHERE p."organization_id"::text = t."organization_id" AND p."environment_id" = t."environment_id";--> statement-breakpoint
-- A goal named no Organization; the Config Store's Environment IDs were unique across them.
UPDATE "analytics_goal" t SET "organization_id" = p."organization_id"::text, "namespace" = p."project" || '--' || p."environment"
  FROM "environment_place" p WHERE p."environment_id" = t."environment_id";--> statement-breakpoint
-- A row whose Environment Cloud never placed can't be named or found again. A Deploy token held to such an Environment
-- is revoked, never widened to every Environment.
DELETE FROM "organization_token" WHERE "environment_id" IS NOT NULL AND "namespace" IS NULL;--> statement-breakpoint
DELETE FROM "environment_canvas_group" WHERE "namespace" IS NULL;--> statement-breakpoint
DELETE FROM "environment_canvas_node_position" WHERE "namespace" IS NULL;--> statement-breakpoint
DELETE FROM "uptime_check" WHERE "namespace" IS NULL;--> statement-breakpoint
DELETE FROM "analytics_goal" WHERE "namespace" IS NULL;--> statement-breakpoint
DELETE FROM "analytics_salt" WHERE "namespace" IS NULL;--> statement-breakpoint
DELETE FROM "analytics_site" WHERE "namespace" IS NULL;--> statement-breakpoint
ALTER TABLE "environment_canvas_group" ALTER COLUMN "namespace" SET NOT NULL;--> statement-breakpoint
ALTER TABLE "environment_canvas_node_position" ALTER COLUMN "namespace" SET NOT NULL;--> statement-breakpoint
ALTER TABLE "uptime_check" ALTER COLUMN "namespace" SET NOT NULL;--> statement-breakpoint
ALTER TABLE "analytics_goal" ALTER COLUMN "organization_id" SET NOT NULL;--> statement-breakpoint
ALTER TABLE "analytics_goal" ALTER COLUMN "namespace" SET NOT NULL;--> statement-breakpoint
ALTER TABLE "analytics_salt" ALTER COLUMN "namespace" SET NOT NULL;--> statement-breakpoint
ALTER TABLE "analytics_site" ALTER COLUMN "namespace" SET NOT NULL;--> statement-breakpoint
DROP TABLE "environment_place";--> statement-breakpoint
ALTER TABLE "environment_canvas_node_position" DROP CONSTRAINT "environment_canvas_node_position_environment_id_resource_type_resource_id_unique";--> statement-breakpoint
DROP INDEX "environment_canvas_group_environment_id_idx";--> statement-breakpoint
DROP INDEX "environment_canvas_node_position_environment_id_idx";--> statement-breakpoint
DROP INDEX "analytics_goal_environment_path_idx";--> statement-breakpoint
ALTER TABLE "organization_token" DROP COLUMN "environment_id";--> statement-breakpoint
ALTER TABLE "environment_canvas_group" DROP COLUMN "environment_id";--> statement-breakpoint
ALTER TABLE "environment_canvas_node_position" DROP COLUMN "environment_id";--> statement-breakpoint
ALTER TABLE "uptime_check" DROP COLUMN "environment_id";--> statement-breakpoint
ALTER TABLE "analytics_goal" DROP COLUMN "environment_id";--> statement-breakpoint
ALTER TABLE "analytics_salt" DROP COLUMN "environment_id";--> statement-breakpoint
ALTER TABLE "analytics_site" DROP COLUMN "environment_id";--> statement-breakpoint
ALTER TABLE "analytics_salt" ADD PRIMARY KEY ("organization_id","namespace","day");--> statement-breakpoint
ALTER TABLE "analytics_site" ADD PRIMARY KEY ("organization_id","namespace");--> statement-breakpoint
ALTER TABLE "environment_canvas_node_position" ADD CONSTRAINT "environment_canvas_node_position_organization_id_namespace_resource_type_resource_id_unique" UNIQUE("organization_id","namespace","resource_type","resource_id");--> statement-breakpoint
CREATE INDEX "environment_canvas_group_namespace_idx" ON "environment_canvas_group" ("organization_id","namespace");--> statement-breakpoint
CREATE INDEX "environment_canvas_node_position_namespace_idx" ON "environment_canvas_node_position" ("organization_id","namespace");--> statement-breakpoint
CREATE UNIQUE INDEX "analytics_goal_namespace_path_idx" ON "analytics_goal" ("organization_id","namespace","path_pattern");--> statement-breakpoint
CREATE UNIQUE INDEX "uptime_check_service_idx" ON "uptime_check" ("organization_id","namespace","service_id");
