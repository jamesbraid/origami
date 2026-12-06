# NFS transcripts

Copied from `nfs/testdata/` in Instigator v0.6.0. Instigator's Go tests and
`tests/transcripts.rs` replay the same files, so a server change that breaks
byte-for-byte compatibility fails in both. To refresh them, copy the files
from a newer Instigator tag and say which tag in this file.

The copied transcript bytes are unchanged. The share fixture seeds the reference
path-table IDs before the large NFSv3 directory listing because the server now
assigns opaque IDs as pages are read. Replies are still compared byte for byte.
