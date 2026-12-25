// An error page shows the admin's words for the error and the request ID to quote.
declare global {
  namespace App {
    interface Error {
      message: string;
      requestId?: string;
    }
    // The edit screen's Move to Trash hands the list what it trashed, for the notice and Undo;
    // Create tells the edit screen it lands on that it was just saved.
    interface PageState {
      trashed?: { slug: string; id: string; title: string };
      created?: boolean;
      // Restoring from the trashed view hands the edit screen its "“Spring sale” is back." notice.
      restored?: string;
      // Deleting a content type hands the Content types screen its "Deleted Products." notice.
      deleted?: string;
      // Add new user names who can sign in now (D6). Never the password: page state is kept in
      // session history.
      invited?: { name: string; email: string };
      // Create published the document too, so the new screen says that rather than "Saved."
      published?: boolean;
      // What was typed during Create that the follow-up save didn't store, with that save's
      // error and the `updatedAt` it was sent on; the new screen puts it back after its load.
      unsaved?: {
        values: Record<string, unknown>;
        updatedAt: string | null;
        error: Pick<import("#lib/api/errors.ts").ApiError, "status" | "title" | "detail" | "code" | "errors" | "requestId">;
      };
    }
  }
}

export {};
