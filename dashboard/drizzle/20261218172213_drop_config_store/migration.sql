CREATE TABLE "environment_place" (
	"organization_id" uuid,
	"environment_id" text,
	"namespace" text NOT NULL,
	"project" text NOT NULL,
	"environment" text NOT NULL,
	CONSTRAINT "environment_place_pkey" PRIMARY KEY("organization_id","environment_id")
);
--> statement-breakpoint
CREATE TABLE "config_store_archive" (
	"organization_id" uuid NOT NULL,
	"kind" text NOT NULL,
	"source" text,
	"source_key" text,
	"environment_id" text NOT NULL,
	"project" text NOT NULL,
	"environment" text NOT NULL,
	"namespace" text,
	"service" text,
	"author" text,
	"at" bigint,
	"payload" jsonb NOT NULL,
	"archived_at" timestamp with time zone DEFAULT now() NOT NULL,
	CONSTRAINT "config_store_archive_pkey" PRIMARY KEY("source","source_key"),
	CONSTRAINT "config_store_archive_kind_check" CHECK ("kind" in ('draft', 'sealed', 'deploy'))
);
--> statement-breakpoint
ALTER TABLE "service_act" DROP CONSTRAINT "service_act_proposal_id_operation_proposals_id_fkey";--> statement-breakpoint
DROP TABLE "machine_remove_attempt";--> statement-breakpoint
DROP TABLE "deployment_run";--> statement-breakpoint
DROP TABLE "upload_chunk";--> statement-breakpoint
DROP TABLE "organization_server_upgrades";--> statement-breakpoint
DROP TABLE "server_upgrade_attempt";--> statement-breakpoint
DROP TABLE "server_drain_attempt";--> statement-breakpoint
DROP TABLE "namespace_cleanup";--> statement-breakpoint
DROP TABLE "operation_request";--> statement-breakpoint
DROP TABLE "service_act";--> statement-breakpoint
DROP TABLE "server_web_traffic_attempt";--> statement-breakpoint
DROP TABLE "organization_cluster_name";--> statement-breakpoint
DROP TABLE "operation_proposals";--> statement-breakpoint
DROP TABLE "ingress_doors_attempt";--> statement-breakpoint
DROP TABLE "service_move";--> statement-breakpoint
DROP TABLE "organization_asks";--> statement-breakpoint
DROP TABLE "deploy_asks";--> statement-breakpoint
CREATE UNIQUE INDEX "environment_place_namespace_idx" ON "environment_place" ("organization_id","namespace");--> statement-breakpoint
CREATE INDEX "config_store_archive_owner_idx" ON "config_store_archive" ("organization_id","kind","environment_id");--> statement-breakpoint
ALTER TABLE "environment_place" ADD CONSTRAINT "environment_place_organization_id_organization_id_fkey" FOREIGN KEY ("organization_id") REFERENCES "organization"("id") ON DELETE CASCADE;--> statement-breakpoint
ALTER TABLE "config_store_archive" ADD CONSTRAINT "config_store_archive_organization_id_organization_id_fkey" FOREIGN KEY ("organization_id") REFERENCES "organization"("id") ON DELETE CASCADE;--> statement-breakpoint
-- Each Environment's names and Namespace, from the Config Store dropped below. A fresh install never had one.
DO $$ BEGIN
  IF to_regclass('public.config_namespace') IS NOT NULL THEN
    INSERT INTO "environment_place" ("organization_id", "environment_id", "namespace", "project", "environment")
    SELECT o."id", e."id", n."namespace", p."name", e."name"
    FROM config_namespace n
      JOIN config_environment e ON e."id" = n."environment_id" AND e."organization_id" = n."organization_id"
      JOIN config_project p ON p."id" = e."project_id" AND p."organization_id" = e."organization_id"
      JOIN "organization" o ON o."id"::text = n."organization_id"
    ON CONFLICT DO NOTHING;
  END IF;
END $$;--> statement-breakpoint
-- The Config Store's drafts, Sealed variables and Deployments, archived in the statement that drops its tables, its
-- migration ledger, change log and forget triggers. Sealed values stay inside each row's text as the ciphertext they were.
DO $$ DECLARE stored record; BEGIN
  IF to_regclass('public.config_environment') IS NOT NULL THEN
    WITH place AS (
      SELECT o."id" AS organization_id, e."id" AS environment_id, p."name" AS project, e."name" AS environment, n."namespace"
      FROM config_environment e
        JOIN config_project p ON p."id" = e."project_id"
        JOIN "organization" o ON o."id"::text = e."organization_id"
        LEFT JOIN config_namespace n ON n."environment_id" = e."id"
    )
    INSERT INTO "config_store_archive"
      ("organization_id", "kind", "source", "source_key", "environment_id", "project", "environment", "namespace", "service", "author", "at", "payload")
    SELECT w.organization_id, 'draft', 'config_environment', jsonb_build_array(x."id")::text, w.environment_id, w.project, w.environment, w."namespace",
      NULL, NULL, NULL, to_jsonb(x)
    FROM place w JOIN config_environment x ON x."id" = w.environment_id
    UNION ALL
    SELECT w.organization_id, 'draft', 'config_staged', jsonb_build_array(x."environment_id", x."key")::text, w.environment_id, w.project, w.environment, w."namespace",
      NULL, x."staged_by", x."at", to_jsonb(x)
    FROM place w JOIN config_staged x ON x."environment_id" = w.environment_id
    UNION ALL
    SELECT w.organization_id, 'draft', 'config_saved', jsonb_build_array(x."environment_id", x."revision")::text, w.environment_id, w.project, w.environment, w."namespace",
      NULL, x."saved_by", x."saved_at", to_jsonb(x)
    FROM place w JOIN config_saved x ON x."environment_id" = w.environment_id
    UNION ALL
    SELECT w.organization_id, 'sealed', 'config_sealed_variable', jsonb_build_array(x."environment_id", x."service_id", x."variable_id", x."key")::text, w.environment_id, w.project, w.environment, w."namespace",
      x."service_id", NULL, NULL, to_jsonb(x)
    FROM place w JOIN config_sealed_variable x ON x."environment_id" = w.environment_id
    UNION ALL
    SELECT w.organization_id, 'sealed', 'config_registry_login', jsonb_build_array(x."environment_id", x."service_id")::text, w.environment_id, w.project, w.environment, w."namespace",
      x."service_id", NULL, NULL, to_jsonb(x)
    FROM place w JOIN config_registry_login x ON x."environment_id" = w.environment_id
    UNION ALL
    SELECT w.organization_id, 'deploy', 'config_deployment', jsonb_build_array(x."id")::text, w.environment_id, w.project, w.environment, x."namespace",
      NULL, coalesce(x."admitted_by_user", x."admitted_by"), x."admitted",
      to_jsonb(x) || jsonb_build_object(
        'rows', coalesce((SELECT jsonb_agg(to_jsonb(r) ORDER BY r."service", r."machine") FROM config_deployment_row r WHERE r."deployment_id" = x."id"), '[]'),
        'steps', coalesce((SELECT jsonb_agg(to_jsonb(t) ORDER BY t."started", t."name", t."service") FROM config_deployment_step t WHERE t."deployment_id" = x."id"), '[]'))
    FROM place w JOIN config_deployment x ON x."environment_id" = w.environment_id
    ON CONFLICT DO NOTHING;
  END IF;
  FOR stored IN SELECT tablename FROM pg_tables
    WHERE schemaname = 'public' AND tablename LIKE 'config\_%' AND tablename <> 'config_store_archive' LOOP
    EXECUTE format('DROP TABLE IF EXISTS public.%I CASCADE', stored.tablename);
  END LOOP;
END $$;--> statement-breakpoint
DROP FUNCTION IF EXISTS "uptime_check_forget_services"();--> statement-breakpoint
DROP FUNCTION IF EXISTS "analytics_forget_environments"();
