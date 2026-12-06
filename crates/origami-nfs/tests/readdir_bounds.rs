use std::sync::Arc;

use origami_nfs::tree::{Content, MemTree, TreeEntry};
use origami_nfs::{FileSystem, Server};

fn words(values: &[u32]) -> Vec<u8> {
    values
        .iter()
        .flat_map(|value| value.to_be_bytes())
        .collect()
}

fn call(version: u32, procedure: u32, args: &[u8]) -> Vec<u8> {
    let mut call = words(&[
        version * 100 + procedure,
        0,
        2,
        100003,
        version,
        procedure,
        0,
        0,
        0,
        0,
    ]);
    call.extend_from_slice(args);
    call
}

#[test]
fn huge_client_counts_produce_bounded_nonfinal_replies() {
    let tree = Arc::new(MemTree::new((0..3000).map(|n| TreeEntry {
        path: format!("file-{n:04}"),
        mode: 0o644,
        mtime: 0,
        content: Content::File(Vec::new()),
    })));
    let root = tree.mount_root(b"/").unwrap();
    let handle = tree.handle(&root);
    let server = Server::new(tree);
    let client = "127.0.0.1:4000".parse().unwrap();
    for (version, procedure) in [(2, 16), (3, 16), (3, 17)] {
        let mut args = Vec::new();
        if version == 3 {
            args.extend(words(&[handle.len() as u32]));
        }
        args.extend_from_slice(&handle);
        if version == 2 {
            args.extend(words(&[0, u32::MAX]));
        } else {
            args.extend(words(&[0, 0, 0, 0, u32::MAX]));
            if procedure == 17 {
                args.extend(words(&[u32::MAX]));
            }
        }
        let reply = server
            .handle_datagram(client, &call(version, procedure, &args))
            .unwrap();
        assert_eq!(u32::from_be_bytes(reply[24..28].try_into().unwrap()), 0);
        assert!(
            reply.len() <= 32768 + 24,
            "version {version} procedure {procedure} sent {} bytes",
            reply.len()
        );
        assert_eq!(
            &reply[reply.len() - 4..],
            &[0; 4],
            "the first page cannot be final"
        );
    }
}
