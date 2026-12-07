import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "#/components/ui/alert-dialog";
import { CopyBlock } from "#/modules/machines/add-server/copy-block";

export function AskedForApproval({ url, onClose }: { url: string | null; onClose: () => void }) {
  return (
    <AlertDialog open={url !== null} onOpenChange={(open) => { if (!open) onClose(); }}>
      <AlertDialogContent className="sm:max-w-md">
        <AlertDialogHeader>
          <AlertDialogTitle>Waiting for approval</AlertDialogTitle>
          <AlertDialogDescription>Send this link to an owner or admin.</AlertDialogDescription>
        </AlertDialogHeader>
        {url === null ? null : <CopyBlock value={url} />}
        <AlertDialogFooter>
          <AlertDialogAction onClick={onClose}>Done</AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
}
