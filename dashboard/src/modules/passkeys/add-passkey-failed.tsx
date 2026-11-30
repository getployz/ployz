import { Alert, AlertDescription, AlertTitle } from "#/components/ui/alert";

/** Why adding a passkey failed: Cloud's refusal as it reads, or "browser" when the browser couldn't make one. */
export function AddPasskeyFailed({ message }: { message: string }) {
  if (message !== "browser") {
    return <Alert variant="destructive"><AlertTitle>{message}</AlertTitle></Alert>;
  }
  return (
    <Alert variant="destructive">
      <AlertTitle>This browser couldn't add a passkey.</AlertTitle>
      <AlertDescription>Try another browser, or a phone or security key from the browser's prompt.</AlertDescription>
    </Alert>
  );
}
