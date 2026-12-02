CREATE TABLE "service_move" (
	"id" uuid PRIMARY KEY,
	"organization_id" uuid NOT NULL,
	"requested_by_user_id" uuid,
	"state" text DEFAULT 'pending' NOT NULL,
	"inngest_run_id" text,
	"requested_at" timestamp with time zone DEFAULT now() NOT NULL,
	"started_at" timestamp with time zone,
	"ended_at" timestamp with time zone,
	"environment_id" text NOT NULL,
	"service" text NOT NULL,
	"qualified" text NOT NULL,
	"from_machine_id" text NOT NULL,
	"to_machine_id" text NOT NULL,
	"report" jsonb,
	"end_code" text,
	"refusal_message" text,
	CONSTRAINT "service_move_state_check" CHECK ("state" in ('pending','running','moved','failed','cancelled','unknown')),
	CONSTRAINT "service_move_run_check" CHECK ("inngest_run_id" is null or length("inngest_run_id") between 1 and 255),
	CONSTRAINT "service_move_from_machine_id_check" CHECK ("from_machine_id" ~ '^[0-9a-f]{32}$'),
	CONSTRAINT "service_move_to_machine_id_check" CHECK ("to_machine_id" ~ '^[0-9a-f]{32}$'),
	CONSTRAINT "service_move_end_code_check" CHECK ("end_code" is null or ("end_code", "state") in (('refused','failed'),('not_started','failed'),('cancelled','cancelled'),('interrupted','unknown'),('lost','unknown'))),
	CONSTRAINT "service_move_refusal_check" CHECK (("end_code" is not distinct from 'refused') = ("refusal_message" is not null)
        and ("refusal_message" is null or length("refusal_message") between 1 and 1024)),
	CONSTRAINT "service_move_state_shape_check" CHECK ((
        ("state" = 'pending'
          and "started_at" is null and "ended_at" is null and "report" is null and "end_code" is null)
        or ("state" = 'running' and "inngest_run_id" is not null
          and "started_at" is not null and "ended_at" is null and "report" is null and "end_code" is null)
        or ("state" = 'moved' and "inngest_run_id" is not null
          and "started_at" is not null and "ended_at" is not null
          and jsonb_typeof("report") = 'object' and "end_code" is null)
        or ("state" in ('failed', 'cancelled')
          and "ended_at" is not null and "report" is null and "end_code" is not null)
        or ("state" = 'unknown' and "inngest_run_id" is not null
          and "started_at" is not null and "ended_at" is not null and "report" is null
          and "end_code" is not null)
      ))
);
--> statement-breakpoint
CREATE UNIQUE INDEX "service_move_one_active_idx" ON "service_move" ("organization_id","qualified") WHERE "state" in ('pending', 'running');--> statement-breakpoint
CREATE UNIQUE INDEX "service_move_run_uidx" ON "service_move" ("inngest_run_id") WHERE "inngest_run_id" is not null;--> statement-breakpoint
CREATE INDEX "service_move_latest_idx" ON "service_move" ("organization_id","environment_id","service","requested_at");--> statement-breakpoint
ALTER TABLE "service_move" ADD CONSTRAINT "service_move_organization_id_organization_id_fkey" FOREIGN KEY ("organization_id") REFERENCES "organization"("id") ON DELETE CASCADE;--> statement-breakpoint
ALTER TABLE "service_move" ADD CONSTRAINT "service_move_requested_by_user_id_user_id_fkey" FOREIGN KEY ("requested_by_user_id") REFERENCES "user"("id") ON DELETE SET NULL;--> statement-breakpoint
SELECT organization_change_attach('service_move', 'organization_id', 'id');
