package app.operit;

import java.io.*;
import java.util.*;
import java.util.zip.ZipEntry;
import java.util.zip.ZipOutputStream;

/** Pin the original files before compression: a rename must not change a ZIP entry. */
final class DiagnosticVolumes implements Closeable {
    private static final int CLIENT_GENERATIONS = 15;
    static final long CLIENT_LIMIT = 4L * 1024 * 1024;
    private final Map<String, FileInputStream> inputs = new LinkedHashMap<>();
    private final Map<String, Long> sizes = new LinkedHashMap<>();
    private final List<String> warnings = new ArrayList<>();

    interface Identity {
        long inode(File file, FileInputStream stream) throws IOException;
    }

    static synchronized long prepareClient(File directory, boolean clear) throws IOException {
        File current = new File(directory, "client.log");
        long length = current.length();
        if (!clear && length <= CLIENT_LIMIT) return length;
        for (int n = CLIENT_GENERATIONS; n >= 1; n--) {
            File to = new File(directory, "client.log." + n);
            if (clear) {
                if (to.isFile() && !to.delete()) throw new IOException("Cannot clear " + to);
                continue;
            }
            File from = n == 1 ? current : new File(directory, "client.log." + (n - 1));
            if (from.isFile() && !from.renameTo(to)) throw new IOException("Cannot rotate " + from);
        }
        if (!clear && !current.createNewFile() && !current.isFile()) {
            throw new IOException("Cannot reopen " + current);
        }
        return 0;
    }

    private static Map<String, File> list(File dir, boolean shared) throws IOException {
        Map<String, File> found = new TreeMap<>();
        if (!dir.exists()) return found;
        File[] files = dir.listFiles();
        if (files == null) throw new IOException("Cannot list " + dir);
        for (File file : files) {
            String name = file.getName();
            if (!name.matches("(operit|toolpkg|client)\\.log(\\.[1-9][0-9]*)?")) continue;
            if (shared && name.startsWith("client.")) continue;
            if (!file.isFile() || !new File(dir.getCanonicalFile(), name).equals(file.getCanonicalFile())) continue;
            found.put((shared ? "public/" : "runtime/") + name, file);
        }
        if (found.size() > 128) throw new IOException("Too many log files in " + dir);
        return found;
    }

    void capture(File directory, boolean shared, Identity identity) {
        try {
            captureStable(directory, shared, identity);
        } catch (IOException | SecurityException error) {
            warnings.add((shared ? "public" : "runtime") + " unavailable: " + error.getMessage());
        }
    }

    private void captureStable(File directory, boolean shared, Identity identity) throws IOException {
        for (int attempt = 0; attempt < 3; attempt++) {
            Map<String, FileInputStream> opened = new LinkedHashMap<>();
            try {
                Map<String, File> files = list(directory, shared);
                Map<String, Long> ids = new HashMap<>();
                for (Map.Entry<String, File> entry : files.entrySet()) {
                    FileInputStream in = new FileInputStream(entry.getValue());
                    opened.put(entry.getKey(), in);
                    ids.put(entry.getKey(), identity.inode(entry.getValue(), in));
                }
                if (!files.equals(list(directory, shared))) continue;
                boolean changed = false;
                for (Map.Entry<String, File> entry : files.entrySet()) {
                    if (identity.inode(entry.getValue(), null) != ids.get(entry.getKey())) changed = true;
                }
                if (changed) continue;
                for (Map.Entry<String, FileInputStream> entry : opened.entrySet()) {
                    sizes.put(entry.getKey(), entry.getValue().getChannel().size());
                }
                inputs.putAll(opened);
                opened.clear();
                if (files.isEmpty()) warnings.add("No logs in " + (shared ? "public" : "runtime"));
                return;
            } catch (FileNotFoundException raced) {
                if (attempt == 2) throw raced;
            } finally {
                for (FileInputStream stream : opened.values()) stream.close();
            }
        }
        throw new IOException("Log rotation in progress; retry export");
    }

    boolean write(File target) throws IOException {
        if (inputs.isEmpty()) throw new IOException("No local log files available");
        boolean core = false, client = false;
        byte[] buffer = new byte[65536];
        StringBuilder index = new StringBuilder("Operit Nova 2084; snapshot epochMs=")
                .append(System.currentTimeMillis()).append("\n.1 newest archive; larger numbers older. Review before sharing.\n");
        try (ZipOutputStream zip = new ZipOutputStream(new BufferedOutputStream(new FileOutputStream(target)))) {
            zip.setLevel(1);
            for (Map.Entry<String, FileInputStream> entry : inputs.entrySet()) {
                String name = entry.getKey();
                core |= name.contains("/operit.log");
                client |= name.contains("/client.log");
                long remaining = sizes.get(name);
                index.append(name).append('\t').append(remaining).append('\n');
                zip.putNextEntry(new ZipEntry(name));
                while (remaining > 0) {
                    int count = entry.getValue().read(buffer, 0, (int)Math.min(remaining, buffer.length));
                    if (count < 0) throw new EOFException("Truncated while exporting " + name);
                    zip.write(buffer, 0, count);
                    remaining -= count;
                }
                zip.closeEntry();
            }
            if (!core) warnings.add("No Core log");
            if (!client) warnings.add("No client log");
            for (String warning : warnings) index.append("WARNING: ").append(warning).append('\n');
            zip.putNextEntry(new ZipEntry("manifest.txt"));
            zip.write(index.toString().getBytes(java.nio.charset.StandardCharsets.UTF_8));
            zip.closeEntry();
        }
        return !warnings.isEmpty();
    }

    @Override public void close() throws IOException {
        IOException failure = null;
        for (FileInputStream stream : inputs.values()) {
            try { stream.close(); } catch (IOException error) { failure = error; }
        }
        if (failure != null) throw failure;
    }
}
