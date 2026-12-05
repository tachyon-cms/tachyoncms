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
    }
  }
}

export {};
