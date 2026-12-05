// An error page shows the admin's words for the error and the request ID to quote.
declare global {
  namespace App {
    interface Error {
      message: string;
      requestId?: string;
    }
  }
}

export {};
