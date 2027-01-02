//! The WXR reader streams: a file far larger than any cap reads in bounded memory, and
//! one text past the cap fails without the reader holding the rest. Its own test binary,
//! so no other test shares the allocator that counts its memory.

use std::io::{BufReader, Read};

use tachyon_import::wxr::{Item, Reader};

#[global_allocator]
static ALLOC: dhat::Alloc = dhat::Alloc;

const MIB: usize = 1 << 20;

/// A file made as it's read: `head`, then `body` repeated until `size` bytes, then `tail`.
struct Made {
    parts: [Vec<u8>; 3],
    size: usize,
    at: usize,
}

impl Made {
    fn new(head: &str, body: &str, tail: &str, size: usize) -> Self {
        Self {
            parts: [head.into(), body.into(), tail.into()],
            size,
            at: 0,
        }
    }
}

impl Read for Made {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        let [head, body, tail] = &self.parts;
        let body_end = head.len() + self.size;
        // The bytes left in the part `at` is in, up to that part's end.
        let left: &[u8] = if self.at < head.len() {
            &head[self.at..]
        } else if self.at < body_end {
            let off = (self.at - head.len()) % body.len();
            &body[off..(off + body_end - self.at).min(body.len())]
        } else if self.at < body_end + tail.len() {
            &tail[self.at - body_end..]
        } else {
            return Ok(0);
        };
        let n = left.len().min(out.len());
        out[..n].copy_from_slice(&left[..n]);
        self.at += n;
        Ok(n)
    }
}

const HEAD: &str = r#"<?xml version="1.0" encoding="UTF-8" ?>
<rss version="2.0" xmlns:content="http://purl.org/rss/1.0/modules/content/" xmlns:wp="http://wordpress.org/export/1.2/">
<channel><title>Big</title><wp:wxr_version>1.2</wp:wxr_version>
"#;

#[test]
fn a_large_file_reads_in_bounded_memory() {
    let profiler = dhat::Profiler::builder().testing().build();

    let content = "<p>Lorem ipsum &amp; more.</p>\n".repeat(300);
    let one = format!(
        "<item><title>T</title><wp:post_id>1</wp:post_id><wp:post_type>post</wp:post_type>\
         <content:encoded><![CDATA[{content}]]></content:encoded>\
         <wp:postmeta><wp:meta_key>k</wp:meta_key><wp:meta_value>v</wp:meta_value></wp:postmeta>\
         </item>\n"
    );
    let size = (96 * MIB / one.len()) * one.len();
    let file = Made::new(HEAD, &one, "</channel></rss>\n", size);
    let mut posts = 0usize;
    for item in Reader::new(BufReader::new(file)) {
        if let Item::Post(p) = item.unwrap() {
            assert_eq!(p.content.len(), content.len());
            posts += 1;
        }
    }
    assert_eq!(posts, size / one.len());

    // One CDATA run of 200 MiB, and one text run of 200 MiB split by references: each is
    // refused at the cap, having held no more than about the cap.
    for body in ["a", "aaaaaaa&amp;"] {
        let open = match body {
            "a" => "<item><content:encoded><![CDATA[",
            _ => "<item><content:encoded>",
        };
        let file = Made::new(&format!("{HEAD}{open}"), body, "", 200 * MIB);
        let last = Reader::new(BufReader::new(file)).last().unwrap();
        let e = last.unwrap_err();
        assert!(e.message.contains("16 MiB"), "{e:?}");
    }

    let peak = dhat::HeapStats::get().max_bytes;
    drop(profiler);
    assert!(peak < 48 * MIB, "peak {} MiB", peak / MIB);
}
