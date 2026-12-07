import { defineConfig } from 'drizzle-kit'

const url = process.env["DATABASE_URL"]

const files = {
  dialect: 'postgresql',
  schema: './src/db/schema.ts',
  out: './drizzle',
  verbose: true,
} as const

// migrate and studio require DATABASE_URL; generate, check and up do not.
export default defineConfig(url ? { ...files, dbCredentials: { url } } : files)
