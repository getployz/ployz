ALTER TABLE "organization_asks" ADD COLUMN "agent_deploys" text DEFAULT 'ask' NOT NULL;--> statement-breakpoint
ALTER TABLE "organization_asks" ADD COLUMN "destructive_deploys" text DEFAULT 'ask' NOT NULL;--> statement-breakpoint
ALTER TABLE "organization_asks" ADD CONSTRAINT "organization_asks_agent_deploys_check" CHECK ("agent_deploys" in ('ask', 'allow'));--> statement-breakpoint
ALTER TABLE "organization_asks" ADD CONSTRAINT "organization_asks_destructive_deploys_check" CHECK ("destructive_deploys" in ('ask', 'allow'));