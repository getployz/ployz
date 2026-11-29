CREATE TABLE "health_event" (
	"id" uuid PRIMARY KEY DEFAULT gen_random_uuid(),
	"organization_id" uuid NOT NULL,
	"machine_id" text NOT NULL,
	"event_id" text NOT NULL,
	"service_id" text NOT NULL,
	"service_name" text NOT NULL,
	"replica" text NOT NULL,
	"container_id" text NOT NULL,
	"deployment_id" text,
	"health" text NOT NULL,
	"occurred_at" timestamp with time zone NOT NULL,
	"received_at" timestamp with time zone DEFAULT now() NOT NULL,
	CONSTRAINT "health_event_health_check" CHECK ("health" in ('healthy', 'failing', 'unhealthy'))
);
--> statement-breakpoint
CREATE UNIQUE INDEX "health_event_machine_event_idx" ON "health_event" ("organization_id","machine_id","event_id");--> statement-breakpoint
CREATE INDEX "health_event_occurred_idx" ON "health_event" ("occurred_at");--> statement-breakpoint
ALTER TABLE "health_event" ADD CONSTRAINT "health_event_machine_fk" FOREIGN KEY ("organization_id","machine_id") REFERENCES "organization_machine"("organization_id","machine_id") ON DELETE CASCADE;