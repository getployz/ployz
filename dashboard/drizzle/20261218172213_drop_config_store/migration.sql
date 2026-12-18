CREATE TABLE "environment_place" (
	"organization_id" uuid,
	"environment_id" text,
	"namespace" text NOT NULL,
	"project" text NOT NULL,
	"environment" text NOT NULL,
	CONSTRAINT "environment_place_pkey" PRIMARY KEY("organization_id","environment_id")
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
ALTER TABLE "environment_place" ADD CONSTRAINT "environment_place_organization_id_organization_id_fkey" FOREIGN KEY ("organization_id") REFERENCES "organization"("id") ON DELETE CASCADE;--> statement-breakpoint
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
-- The Config Store's tables and its migration ledger; their change log and forget triggers go with them.
DO $$ DECLARE stored record; BEGIN
  FOR stored IN SELECT tablename FROM pg_tables WHERE schemaname = 'public' AND tablename LIKE 'config\_%' LOOP
    EXECUTE format('DROP TABLE IF EXISTS public.%I CASCADE', stored.tablename);
  END LOOP;
END $$;--> statement-breakpoint
DROP FUNCTION IF EXISTS "uptime_check_forget_services"();--> statement-breakpoint
DROP FUNCTION IF EXISTS "analytics_forget_environments"();
