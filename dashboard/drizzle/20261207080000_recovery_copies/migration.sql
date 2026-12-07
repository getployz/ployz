ALTER TABLE "organization_passkey_copy" RENAME TO "organization_recovery_copy";--> statement-breakpoint
ALTER TABLE "organization_recovery_copy" DROP CONSTRAINT "organization_passkey_copy_pkey";--> statement-breakpoint
ALTER TABLE "organization_recovery_copy" RENAME CONSTRAINT "organization_passkey_copy_organization_id_organization_id_fkey" TO "organization_recovery_copy_organization_id_organization_id_fkey";--> statement-breakpoint
ALTER TABLE "organization_recovery_copy" RENAME CONSTRAINT "organization_passkey_copy_passkey_fkey" TO "organization_recovery_copy_passkey_fkey";--> statement-breakpoint
ALTER TABLE "organization_recovery_copy" RENAME CONSTRAINT "organization_passkey_copy_sealing_public_key_check" TO "organization_recovery_copy_sealing_public_key_check";--> statement-breakpoint
ALTER TABLE "organization_recovery_copy" RENAME CONSTRAINT "organization_passkey_copy_copy_check" TO "organization_recovery_copy_copy_check";--> statement-breakpoint
DROP INDEX "organization_passkey_copy_organization_idx";--> statement-breakpoint
ALTER TABLE "organization_recovery_copy" ADD COLUMN "holder_kind" text;--> statement-breakpoint
ALTER TABLE "organization_recovery_copy" ADD COLUMN "holder_code" text;--> statement-breakpoint
ALTER TABLE "organization_recovery_copy" ADD COLUMN "session_id" uuid;--> statement-breakpoint
DELETE FROM "organization_recovery_copy" AS "copy" WHERE NOT EXISTS (
	SELECT 1 FROM "member" WHERE "member"."user_id" = "copy"."user_id" AND "member"."organization_id" = "copy"."organization_id"
);--> statement-breakpoint
UPDATE "organization_recovery_copy" SET "holder_kind" = 'passkey', "holder_code" = "passkey_code";--> statement-breakpoint
ALTER TABLE "organization_recovery_copy" ALTER COLUMN "passkey_code" DROP NOT NULL;--> statement-breakpoint
ALTER TABLE "organization_recovery_copy" ADD CONSTRAINT "organization_recovery_copy_pkey" PRIMARY KEY("organization_id","sealing_public_key","holder_kind","holder_code");--> statement-breakpoint
ALTER TABLE "organization_recovery_copy" ADD CONSTRAINT "organization_recovery_copy_holder_check" CHECK (("holder_kind" = 'passkey' and "passkey_code" = "holder_code" and "session_id" is null) or ("holder_kind" = 'device' and "passkey_code" is null and "session_id" is not null));--> statement-breakpoint
ALTER TABLE "organization_recovery_copy" ADD CONSTRAINT "organization_recovery_copy_holder_code_check" CHECK ("holder_code" ~ '^[a-z2-7]{10}$');--> statement-breakpoint
CREATE INDEX "organization_recovery_copy_user_idx" ON "organization_recovery_copy" ("organization_id","user_id","sealing_public_key");--> statement-breakpoint
ALTER TABLE "organization_recovery_copy" ADD CONSTRAINT "organization_recovery_copy_session_id_session_id_fkey" FOREIGN KEY ("session_id") REFERENCES "session"("id") ON DELETE CASCADE;--> statement-breakpoint
ALTER TABLE "organization_recovery_copy" ADD CONSTRAINT "organization_recovery_copy_member_fkey" FOREIGN KEY ("user_id","organization_id") REFERENCES "member"("user_id","organization_id") ON DELETE CASCADE;
