package com.mumeum.mobile;

import android.content.ContentProvider;
import android.content.ContentValues;
import android.database.Cursor;
import android.database.MatrixCursor;
import android.net.Uri;
import android.os.ParcelFileDescriptor;
import android.provider.OpenableColumns;

import java.io.File;
import java.io.FileNotFoundException;

/**
 * Minimal read-only provider that exposes files under {@code <filesDir>/perf/} so the
 * Android share sheet (e.g. LocalSend) can read them. Avoids an androidx dependency.
 */
public class PerfFileProvider extends ContentProvider {
    public static final String AUTHORITY = "com.mumeum.mobile.perfshare";

    private File resolve(Uri uri) throws FileNotFoundException {
        String name = uri.getLastPathSegment();
        if (name == null || name.contains("/") || name.contains("..")) {
            throw new FileNotFoundException("invalid name");
        }
        File filesDir = getContext().getFilesDir();
        File[] candidates = new File[] {
            new File(new File(filesDir, ".mumeum-mobile/perf"), name),
            new File(new File(filesDir, "perf"), name),
        };
        for (File candidate : candidates) {
            if (candidate.isFile()) {
                return candidate;
            }
        }
        throw new FileNotFoundException(name);
    }

    @Override
    public boolean onCreate() {
        return true;
    }

    @Override
    public ParcelFileDescriptor openFile(Uri uri, String mode) throws FileNotFoundException {
        return ParcelFileDescriptor.open(resolve(uri), ParcelFileDescriptor.MODE_READ_ONLY);
    }

    @Override
    public android.content.res.AssetFileDescriptor openAssetFile(Uri uri, String mode)
            throws FileNotFoundException {
        File file = resolve(uri);
        ParcelFileDescriptor pfd = ParcelFileDescriptor.open(file, ParcelFileDescriptor.MODE_READ_ONLY);
        return new android.content.res.AssetFileDescriptor(pfd, 0, file.length());
    }

    @Override
    public Cursor query(Uri uri, String[] projection, String selection, String[] args, String sort) {
        try {
            File file = resolve(uri);
            // Mirror androidx FileProvider: return only the columns we can answer, and never
            // a column with a null value. Receivers probe unknown columns (e.g. "_data").
            String[] requested = projection != null
                ? projection
                : new String[] {OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE};
            java.util.ArrayList<String> cols = new java.util.ArrayList<>();
            java.util.ArrayList<Object> values = new java.util.ArrayList<>();
            for (String c : requested) {
                if (OpenableColumns.DISPLAY_NAME.equals(c)) {
                    cols.add(OpenableColumns.DISPLAY_NAME);
                    values.add(file.getName());
                } else if (OpenableColumns.SIZE.equals(c)) {
                    cols.add(OpenableColumns.SIZE);
                    values.add(file.length());
                }
            }
            MatrixCursor cursor = new MatrixCursor(cols.toArray(new String[0]), 1);
            cursor.addRow(values.toArray());
            return cursor;
        } catch (FileNotFoundException e) {
            return null;
        }
    }

    @Override
    public String getType(Uri uri) {
        return "application/json";
    }

    @Override
    public String[] getStreamTypes(Uri uri, String mimeTypeFilter) {
        return new String[] { "application/json" };
    }

    @Override
    public Uri insert(Uri uri, ContentValues values) {
        return null;
    }

    @Override
    public int delete(Uri uri, String selection, String[] args) {
        return 0;
    }

    @Override
    public int update(Uri uri, ContentValues values, String selection, String[] args) {
        return 0;
    }
}
