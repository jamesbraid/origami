package fans.irix.origami;

import android.content.ContentProvider;
import android.content.ContentValues;
import android.content.res.AssetFileDescriptor;
import android.database.Cursor;
import android.database.MatrixCursor;
import android.net.Uri;
import android.os.ParcelFileDescriptor;
import android.os.CancellationSignal;
import android.os.Bundle;
import android.provider.OpenableColumns;
import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;

public class MediaFixtureProvider extends ContentProvider {
    private volatile boolean cancelOpened;
    private volatile boolean cancelEntered;
    private CountDownLatch addDiskRelease = new CountDownLatch(0);
    private boolean addDiskActive;
    private boolean addDiskStarted;
    private String addDiskId;
    private boolean isAddDisk(Uri uri) {
        return uri.getPathSegments().size() == 2 && ("add-disk".equals(uri.getPathSegments().get(0)) || "add-chd".equals(uri.getPathSegments().get(0)));
    }
    @Override public synchronized Bundle call(String method, String arg, Bundle extras) {
        if ("add-disk-reset".equals(method)) {
            if (arg == null || arg.isEmpty() || addDiskActive) throw new IllegalStateException("add-disk fixture is active or invalid");
            addDiskId = arg;
            addDiskRelease = new CountDownLatch(1);
            addDiskStarted = false;
        } else if ("add-disk-release".equals(method)) {
            if (!argMatches(arg)) throw new IllegalStateException("unknown add-disk fixture");
            addDiskRelease.countDown();
        } else if ("add-disk-state".equals(method)) {
            if (!argMatches(arg)) throw new IllegalStateException("unknown add-disk fixture");
            Bundle result = new Bundle();
            result.putBoolean("started", addDiskStarted);
            result.putBoolean("active", addDiskActive);
            return result;
        } else {
            return super.call(method, arg, extras);
        }
        return Bundle.EMPTY;
    }
    private boolean argMatches(String arg) { return arg != null && arg.equals(addDiskId); }
    @Override public boolean onCreate() { return true; }
    @Override public String getType(Uri uri) { return "application/octet-stream"; }
    @Override public Cursor query(Uri uri, String[] projection, String selection, String[] args, String order) {
        String fixture = uri.getLastPathSegment();
        if ("cancel-reset".equals(fixture)) {
            cancelOpened = false;
            cancelEntered = false;
            return new MatrixCursor(new String[]{"reset"}, 0);
        }
        if ("cancel-state".equals(fixture)) {
            MatrixCursor state = new MatrixCursor(new String[]{"opened", "entered"});
            state.addRow(new Object[]{cancelOpened ? 1 : 0, cancelEntered ? 1 : 0});
            return state;
        }
        if (isAddDisk(uri)) {
            MatrixCursor cursor = new MatrixCursor(new String[]{OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE});
            boolean chd = "add-chd".equals(uri.getPathSegments().get(0));
            cursor.addRow(new Object[]{chd ? "additional.chd" : "additional.img", chd ? 64L : 4L});
            return cursor;
        }
        if (!"stale-file".equals(fixture) && !"stale-pipe".equals(fixture) && !"failed-pipe".equals(fixture)) {
            return null;
        }
        MatrixCursor cursor = new MatrixCursor(new String[]{OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE});
        cursor.addRow(new Object[]{"octane.chd", 2L});
        return cursor;
    }
    @Override public Uri insert(Uri uri, ContentValues values) { return null; }
    @Override public int delete(Uri uri, String selection, String[] args) { return 0; }
    @Override public int update(Uri uri, ContentValues values, String selection, String[] args) { return 0; }
    private void blockCancellation(Uri uri, CancellationSignal signal) {
        if ("cancel-stall".equals(uri.getLastPathSegment()) && signal != null && !cancelOpened) {
            signal.setOnCancelListener(() -> {
                cancelEntered = true;
                try { Thread.sleep(3000); } catch (InterruptedException ignored) { }
            });
            cancelOpened = true;
            try { Thread.sleep(10000); } catch (InterruptedException ignored) { }
        }
    }
    @Override public AssetFileDescriptor openTypedAssetFile(Uri uri, String type, Bundle opts, CancellationSignal signal) throws java.io.FileNotFoundException {
        blockCancellation(uri, signal);
        return super.openTypedAssetFile(uri, type, opts, signal);
    }
    @Override public AssetFileDescriptor openAssetFile(Uri uri, String mode, CancellationSignal signal) throws java.io.FileNotFoundException {
        blockCancellation(uri, signal);
        return super.openAssetFile(uri, mode, signal);
    }
    @Override public ParcelFileDescriptor openFile(Uri uri, String mode, CancellationSignal signal) throws java.io.FileNotFoundException {
        blockCancellation(uri, signal);
        return openFile(uri, mode);
    }
    @Override public ParcelFileDescriptor openFile(Uri uri, String mode) throws java.io.FileNotFoundException {
        String fixture = uri.getLastPathSegment();
        if ("stale-file".equals(fixture)) {
            File file = null;
            try {
                file = File.createTempFile("media-fixture", ".chd", getContext().getCacheDir());
                try (FileOutputStream output = new FileOutputStream(file)) {
                    output.write(new byte[]{1, 2, 3, 4});
                }
                return ParcelFileDescriptor.open(file, ParcelFileDescriptor.MODE_READ_ONLY);
            } catch (IOException error) {
                throw new java.io.FileNotFoundException(error.toString());
            } finally {
                if (file != null) file.delete();
            }
        }
        final CountDownLatch addGate;
        synchronized (this) {
            if (isAddDisk(uri)) {
                if (!argMatches(uri.getLastPathSegment()) || addDiskActive) throw new java.io.FileNotFoundException("add-disk fixture is active or unknown");
                addDiskActive = true;
                addGate = addDiskRelease;
            } else {
                addGate = null;
            }
        }
        ParcelFileDescriptor[] pipe;
        try {
            pipe = "failed-pipe".equals(fixture) || addGate != null
                    ? ParcelFileDescriptor.createReliablePipe() : ParcelFileDescriptor.createPipe();
        } catch (IOException error) {
            if (addGate != null) synchronized (this) { addDiskActive = false; }
            throw new java.io.FileNotFoundException(error.toString());
        }
        new Thread(() -> {
            try (ParcelFileDescriptor.AutoCloseOutputStream output = new ParcelFileDescriptor.AutoCloseOutputStream(pipe[1])) {
                if ("stall".equals(fixture) || "notify-stall".equals(fixture) || "cancel-stall".equals(fixture)) {
                    output.write(1);
                    output.flush();
                    try { Thread.sleep("notify-stall".equals(fixture) ? 30000 : 10000); } catch (InterruptedException ignored) { }
                } else if ("failed-pipe".equals(fixture)) {
                    output.write(new byte[]{1, 2});
                    pipe[1].closeWithError("fixture read failed");
                } else {
                    if (isAddDisk(uri) && "add-chd".equals(uri.getPathSegments().get(0))) {
                        byte[] header = new byte[64];
                        System.arraycopy("MComprHD".getBytes(java.nio.charset.StandardCharsets.US_ASCII), 0, header, 0, 8);
                        header[15] = 5;
                        header[62] = 2;
                        output.write(header);
                    } else {
                        output.write("short".equals(fixture) ? new byte[]{1, 2} : new byte[]{1, 2, 3, 4});
                    }
                    if (addGate != null) {
                        output.flush();
                        synchronized (this) { addDiskStarted = true; }
                        try {
                            if (!addGate.await(20, TimeUnit.SECONDS)) pipe[1].closeWithError("add-disk fixture timed out");
                        } catch (InterruptedException error) {
                            Thread.currentThread().interrupt();
                            pipe[1].closeWithError("add-disk fixture interrupted");
                        }
                    }
                }
            } catch (IOException error) {
                throw new RuntimeException(error);
            } finally {
                if (addGate != null) synchronized (this) { addDiskActive = false; }
            }
        }).start();
        return pipe[0];
    }
}
