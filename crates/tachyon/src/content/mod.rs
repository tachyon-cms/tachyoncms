//! `tachyon content`: a folder of Markdown and JSON files, kept on a server.

#[allow(dead_code)] // push walks the folder from step 5 on
pub mod files;
#[allow(dead_code)] // push reads files from step 5 on
pub mod front_matter;
#[cfg(test)]
mod front_matter_fuzz;

use std::path::PathBuf;

use crate::client::{self, ClientArgs, Exit, Fatal};

/// `tachyon content push`.
#[derive(clap::Args)]
#[allow(dead_code)] // the flags are read once push sends documents (step 5 on)
pub struct PushArgs {
    /// The folder to push: one subfolder per collection.
    pub dir: PathBuf,
    #[command(flatten)]
    pub client: ClientArgs,
    /// Show what would change, without changing anything.
    #[arg(long)]
    pub dry_run: bool,
    /// Publish what's pushed.
    #[arg(long)]
    pub publish: bool,
    /// Push only this collection. Repeat for more.
    #[arg(long = "collection")]
    pub collections: Vec<String>,
    /// The upload collection new images go to.
    #[arg(long)]
    pub upload_to: Option<String>,
}

/// Pushes `args.dir`. For now it only checks the folder, the key and the server.
pub async fn push(args: PushArgs) -> Exit {
    match check(&args).await {
        Ok(()) => Exit::Ok,
        Err(Fatal(why)) => {
            eprintln!("{why}");
            Exit::Stopped
        }
    }
}

async fn check(args: &PushArgs) -> Result<(), Fatal> {
    if !args.dir.is_dir() {
        return Err(Fatal(format!("{} isn't a folder", args.dir.display())));
    }
    let key = std::env::var("TACHYON_API_KEY").ok();
    let (server, key) = client::key_and_server(&args.client, key)?;
    client::connect(server, &key)?.first_contact().await?;
    Ok(())
}
