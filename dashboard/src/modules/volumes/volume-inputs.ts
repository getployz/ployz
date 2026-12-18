import { Schema } from "effect";
import { SignedStep } from "#/lib/signed-schema";

export const SignedJson = Schema.fromJsonString(SignedStep);
