CREATE TABLE "environment_canvas_group" (
	"id" uuid PRIMARY KEY DEFAULT gen_random_uuid(),
	"organization_id" uuid NOT NULL,
	"environment_id" uuid NOT NULL,
	"parent_group_id" uuid,
	"name" text NOT NULL,
	"color" text DEFAULT 'neutral' NOT NULL,
	"collapsed" boolean DEFAULT false NOT NULL,
	"created_at" timestamp with time zone DEFAULT now() NOT NULL,
	"updated_at" timestamp with time zone DEFAULT now() NOT NULL
);
--> statement-breakpoint
ALTER TABLE "environment_canvas_node_position" ADD COLUMN "group_id" uuid;--> statement-breakpoint
CREATE INDEX "environment_canvas_group_environment_id_idx" ON "environment_canvas_group" ("environment_id");--> statement-breakpoint
CREATE INDEX "environment_canvas_group_organization_id_idx" ON "environment_canvas_group" ("organization_id");--> statement-breakpoint
CREATE INDEX "environment_canvas_group_parent_group_id_idx" ON "environment_canvas_group" ("parent_group_id");--> statement-breakpoint
CREATE INDEX "environment_canvas_node_position_group_id_idx" ON "environment_canvas_node_position" ("group_id");--> statement-breakpoint
ALTER TABLE "environment_canvas_group" ADD CONSTRAINT "environment_canvas_group_organization_id_organization_id_fkey" FOREIGN KEY ("organization_id") REFERENCES "organization"("id") ON DELETE CASCADE;--> statement-breakpoint
ALTER TABLE "environment_canvas_group" ADD CONSTRAINT "environment_canvas_group_T00A0nFTmKXY_fkey" FOREIGN KEY ("parent_group_id") REFERENCES "environment_canvas_group"("id") ON DELETE SET NULL;--> statement-breakpoint
ALTER TABLE "environment_canvas_node_position" ADD CONSTRAINT "environment_canvas_node_position_u6OkXXxBfJVA_fkey" FOREIGN KEY ("group_id") REFERENCES "environment_canvas_group"("id") ON DELETE SET NULL;
--> statement-breakpoint
SELECT organization_change_attach('environment_canvas_group', 'organization_id', 'id');
