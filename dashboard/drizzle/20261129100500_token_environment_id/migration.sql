-- A Deploy token now names its one Environment by ID. One that named Environments by name is revoked: make a new one with `ployz token new --preset deploy --env ENV --project PROJECT`.
DELETE FROM "organization_token" WHERE "environments" IS NOT NULL;--> statement-breakpoint
ALTER TABLE "organization_token" ADD COLUMN "environment_id" uuid;--> statement-breakpoint
ALTER TABLE "organization_token" DROP COLUMN "environments";
