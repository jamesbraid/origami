package fans.irix.origami;

import android.content.ContentProvider;
import android.content.ContentValues;
import android.content.Intent;
import android.database.Cursor;
import android.database.MatrixCursor;
import android.net.Uri;
import android.os.Bundle;
import android.os.ParcelFileDescriptor;
import android.provider.DocumentsContract;
import android.provider.DocumentsProvider;
import java.io.File;
import java.io.FileNotFoundException;

public class MachineArchiveFixtureProvider extends DocumentsProvider {
    public static class GrantProvider extends ContentProvider {
        @Override public boolean onCreate() { return true; }
        @Override public Bundle call(String method, String arg, Bundle extras) {
            if (!"grant".equals(method)) throw new IllegalArgumentException(method);
            String packageName = getCallingPackage();
            if (packageName == null) throw new SecurityException("Missing caller package");
            Uri tree = DocumentsContract.buildTreeDocumentUri(
                getContext().getPackageName() + ".archive.fixture.provider", arg);
            getContext().grantUriPermission(packageName, tree, Intent.FLAG_GRANT_READ_URI_PERMISSION |
                Intent.FLAG_GRANT_WRITE_URI_PERMISSION | Intent.FLAG_GRANT_PREFIX_URI_PERMISSION);
            return Bundle.EMPTY;
        }
        @Override public Cursor query(Uri uri, String[] projection, String selection, String[] args, String sort) { throw new UnsupportedOperationException(); }
        @Override public String getType(Uri uri) { throw new UnsupportedOperationException(); }
        @Override public Uri insert(Uri uri, ContentValues values) { throw new UnsupportedOperationException(); }
        @Override public int delete(Uri uri, String selection, String[] args) { throw new UnsupportedOperationException(); }
        @Override public int update(Uri uri, ContentValues values, String selection, String[] args) { throw new UnsupportedOperationException(); }
    }
    private File root;
    @Override public boolean onCreate() {
        root = new File(getContext().getCacheDir(), "machine-archive-fixture");
        root.mkdirs();
        return true;
    }
    private File file(String id) { return id.equals("root") ? root : new File(root, id.substring(5)); }
    private String id(File file) { return file.equals(root) ? "root" : "root/" + root.toPath().relativize(file.toPath()); }
    private String[] columns(String[] projection) {
        return projection != null ? projection : new String[]{DocumentsContract.Document.COLUMN_DOCUMENT_ID,
            DocumentsContract.Document.COLUMN_DISPLAY_NAME, DocumentsContract.Document.COLUMN_MIME_TYPE,
            DocumentsContract.Document.COLUMN_FLAGS, DocumentsContract.Document.COLUMN_SIZE};
    }
    private void add(MatrixCursor cursor, String[] projection, File file) {
        Object[] values = new Object[projection.length];
        for (int i = 0; i < projection.length; i++) {
            switch (projection[i]) {
                case DocumentsContract.Document.COLUMN_DOCUMENT_ID: values[i] = id(file); break;
                case DocumentsContract.Document.COLUMN_DISPLAY_NAME: values[i] = file.getName(); break;
                case DocumentsContract.Document.COLUMN_MIME_TYPE: values[i] = file.isDirectory() ? DocumentsContract.Document.MIME_TYPE_DIR : "application/octet-stream"; break;
                case DocumentsContract.Document.COLUMN_FLAGS: values[i] = DocumentsContract.Document.FLAG_SUPPORTS_WRITE | DocumentsContract.Document.FLAG_SUPPORTS_DELETE | DocumentsContract.Document.FLAG_DIR_SUPPORTS_CREATE; break;
                case DocumentsContract.Document.COLUMN_SIZE: values[i] = file.getParentFile() != null && file.getParentFile().getName().startsWith("unknown-") ? null : file.length(); break;
                default: break;
            }
        }
        cursor.addRow(values);
    }
    @Override public Cursor queryRoots(String[] projection) { return new MatrixCursor(projection == null ? new String[0] : projection); }
    @Override public Cursor queryDocument(String documentId, String[] projection) {
        String[] columns = columns(projection);
        MatrixCursor result = new MatrixCursor(columns);
        add(result, columns, file(documentId));
        return result;
    }
    @Override public Cursor queryChildDocuments(String parentId, String[] projection, String sortOrder) {
        String[] columns = columns(projection);
        MatrixCursor result = new MatrixCursor(columns);
        if ("root/wide".equals(parentId)) {
            for (int i = 0; i < 10001; i++) add(result, columns, new File(file(parentId), "file" + i));
            return result;
        }
        File[] files = file(parentId).listFiles();
        if (files != null) for (File entry : files) add(result, columns, entry);
        return result;
    }
    @Override public ParcelFileDescriptor openDocument(String documentId, String mode, android.os.CancellationSignal signal) throws FileNotFoundException {
        return ParcelFileDescriptor.open(file(documentId), ParcelFileDescriptor.parseMode(mode));
    }
    @Override public String createDocument(String parentId, String mime, String name) throws FileNotFoundException {
        if ("root".equals(parentId) && name.startsWith("reuse-")) return "root/keep";
        File child = new File(file(parentId), name);
        try {
            boolean created = DocumentsContract.Document.MIME_TYPE_DIR.equals(mime) ? child.mkdir() : child.createNewFile();
            if (!created) throw new FileNotFoundException(name);
            return id(child);
        } catch (java.io.IOException e) { throw new FileNotFoundException(e.toString()); }
    }
    @Override public void deleteDocument(String documentId) { delete(file(documentId)); }
    private void delete(File file) {
        File[] entries = file.listFiles();
        if (entries != null) for (File entry : entries) delete(entry);
        file.delete();
    }
    @Override public boolean isChildDocument(String parentId, String documentId) {
        return documentId.startsWith(parentId + "/");
    }
}
