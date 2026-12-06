# Origami NFS

The server limits NFSv2 and NFSv3 READDIR reply bodies to 32 KiB. For a host share, each request scans the directory to select the next
page by name-hash cookie. It retains a bounded set of names and reads attributes
only for page candidates. A large directory therefore takes more scans as the
client advances, but one request does not hold the whole directory in memory.

Cookies use a 31-bit name hash so a removed entry does not shift the others.
A collision in a selected page returns an I/O error instead of skipping a name.
A name inserted before the client's last cookie may not appear until a new
listing starts. If every candidate disappears in two consecutive scans, the
request returns an I/O error and the client can retry from its last cookie.
The full `FileSystem::read_dir` API remains available to callers that need a
complete listing.
